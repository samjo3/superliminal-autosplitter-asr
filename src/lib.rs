#![no_std]
mod util;

extern crate alloc;

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

use core::fmt::Debug;

use alloc::string::{String, ToString};
use asr::{
    Address, Address64, Process,
    future::{next_tick, retry},
    game_engine::unity::{
        mono::{Class, Module},
        scene_manager::SceneManager,
    },
    time::Duration,
    timer::{self},
    watcher::Watcher,
};

use crate::util::SceneObjectsIterator;

const PROCESS_NAME: &str = "SuperliminalSteam";

asr::async_main!(stable);
asr::panic_handler!();

async fn main() {
    loop {
        let process = Process::wait_attach(PROCESS_NAME).await;

        process
            .until_closes(async {
                let scene_manager = SceneManager::wait_attach(&process).await;

                let mut state = Watchers::new();
                state.init(&process, &scene_manager).await;

                loop {
                    state.update(&process, &scene_manager);

                    timer::set_game_time(state.game_time());
                    if state.should_reset() {
                        timer::reset();
                    }
                    if state.should_start() {
                        timer::start();
                    }
                    if state.should_split() {
                        timer::split();
                    }
                    if state.is_loading() {
                        timer::pause_game_time();
                    } else {
                        timer::resume_game_time();
                    }

                    next_tick().await;
                }
            })
            .await;
    }
}

#[derive(Debug, Class, Clone, Copy)]
struct SaveAndCheckpointManager {
    #[rename = "elapsedTimeSinceStart"]
    elapsed_time: f64,
    #[rename = "isCountingPlayTimeOverall"]
    is_counting_time_overall: bool,
    #[rename = "isCountingPlayTimeThisScene"]
    is_counting_time_this_scene: bool,
    #[rename = "freezeSpeedRunTimer"]
    is_timer_frozen: bool,
    #[rename = "lastSaveGameState"]
    save_game_state_ptr: Address64,
}

impl SaveAndCheckpointManager {
    async fn wait_get_static_instance(process: &Process, scene_manager: &SceneManager) -> Address {
        retry(|| {
            let scene = scene_manager.get_dont_destroy_on_load_scene()?;
            let game_manager = scene.get_game_object(process, "GameManager")?;
            let comp = game_manager.get_component(process, "SaveAndCheckpointManager")?;
            comp.managed(process)
        })
        .await
    }

    fn save_game_state(
        &self,
        process: &Process,
        klass: &SaveGameStateBinding,
    ) -> Option<SaveGameState> {
        klass.read(process, self.save_game_state_ptr.into()).ok()
    }
}

#[derive(Debug, Class, Clone, Copy)]
struct SaveGameState {
    #[rename = "LevelName"]
    level_name_bytes: [u8; 64],
}

impl SaveGameState {
    fn level_name(&self) -> String {
        read_mono_string(&self.level_name_bytes)
    }
}

fn read_mono_string(bytes: &[u8]) -> String {
    let len = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let len = (len.max(0) as usize).min((bytes.len() - 4) / 2);

    let units = bytes[4..4 + len * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]));

    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

struct Watchers {
    cs_manager: Watcher<SaveAndCheckpointManager>,
    save_game: Watcher<SaveGameState>,
    scene_name: Watcher<String>,

    cs_manager_instance: Option<Address>,
    cs_manager_class: Option<SaveAndCheckpointManagerBinding>,
    save_game_class: Option<SaveGameStateBinding>,
}

impl Watchers {
    fn new() -> Self {
        Self {
            cs_manager: Watcher::new(),
            save_game: Watcher::new(),
            scene_name: Watcher::new(),
            cs_manager_instance: None,
            cs_manager_class: None,
            save_game_class: None,
        }
    }

    async fn init(&mut self, process: &Process, scene_manager: &SceneManager) {
        let module = Module::wait_attach_auto_detect(&process).await;
        let image = module.wait_get_default_image(&process).await;
        let firstpass = module
            .wait_get_image(&process, "Assembly-CSharp-firstpass")
            .await;
        self.cs_manager_class =
            Some(SaveAndCheckpointManager::bind(process, &module, &image).await);
        self.save_game_class = Some(SaveGameState::bind(process, &module, &firstpass).await);
        self.cs_manager_instance =
            Some(SaveAndCheckpointManager::wait_get_static_instance(process, scene_manager).await)
    }

    fn update(&mut self, process: &Process, scene_manager: &SceneManager) {
        let cs_manager_instance = self
            .cs_manager_instance
            .expect("must call init before update");
        let cs_manager_class = self
            .cs_manager_class
            .as_ref()
            .expect("must call init before update");
        let save_game_class = self
            .save_game_class
            .as_ref()
            .expect("must call init before update");

        if let Some(cs_manager) = cs_manager_class.read(process, cs_manager_instance).ok() {
            self.cs_manager.update(Some(cs_manager));
        }
        if let Some(save_game) = self.cs_manager.pair.as_deref().and_then(|csm| {
            save_game_class
                .read(process, csm.save_game_state_ptr.into())
                .ok()
        }) {
            self.save_game.update(Some(save_game));
        }
        if let Some(scene_name) = scene_manager
            .get_current_scene(process)
            .and_then(|s| s.name(process, scene_manager))
            .ok()
        {
            self.scene_name.update(Some(scene_name));
        }
    }

    fn should_start(&self) -> bool {
        if let Some(cs_manager) = self.cs_manager.pair {
            // Start on timer starting
            if cs_manager
                .map(|m| m.is_counting_time_overall)
                .changed_to(&true)
            {
                return true;
            }

            // Start on timer restarting
            if cs_manager.map(|m| m.elapsed_time).decreased() {
                return true;
            }
        };
        return false;
    }

    fn should_split(&self) -> bool {
        if let Some(cs_manager) = self.cs_manager.pair
            && let Some(scene_name) = &self.scene_name.pair
        {
            if **scene_name != SceneName::MAIN_MENU
                && cs_manager
                    .map(|m| m.is_counting_time_this_scene)
                    .changed_to(&false)
            {
                return true;
            }

            if cs_manager.map(|m| m.is_timer_frozen).changed_to(&true) {
                return true;
            }
        }
        return false;
    }

    fn should_reset(&self) -> bool {
        // Reset on return to menu
        if let Some(scene_name) = &self.scene_name.pair
            && scene_name.changed_to(&SceneName::MAIN_MENU.to_string())
        {
            return true;
        }

        // Reset on timer restarting
        if let Some(cs_manager) = self.cs_manager.pair
            && cs_manager.map(|m| m.elapsed_time).decreased()
        {
            return true;
        }

        return false;
    }

    fn game_time(&self) -> Duration {
        Duration::seconds_f64(
            self.cs_manager
                .pair
                .map(|m| m.elapsed_time)
                .unwrap_or_default(),
        )
    }

    fn is_loading(&self) -> bool {
        self.scene_name
            .pair
            .as_ref()
            .is_some_and(|s| s.starts_with("LoadScene"))
    }
}

struct SceneName;
impl SceneName {
    const MAIN_MENU: &'static str = "StartScreen_Live";
}
