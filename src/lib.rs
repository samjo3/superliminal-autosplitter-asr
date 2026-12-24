#![no_std]
mod util;

extern crate alloc;

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

use core::fmt::Debug;

use alloc::{format, string::String};
use asr::{
    Address, Address64, Process,
    future::{next_tick, retry},
    game_engine::unity::{
        mono::{Class, Module},
        scene_manager::SceneManager,
    },
    print_message,
    settings::Gui,
    time::Duration,
    timer::{self},
    watcher::Watcher,
};

use crate::util::SceneObjectsIterator;

const PROCESS_NAME: &str = "SuperliminalSteam";

asr::async_main!(stable);
asr::panic_handler!();

async fn main() {
    let mut settings = Settings::register();
    loop {
        let process = Process::wait_attach(PROCESS_NAME).await;

        process
            .until_closes(async {
                let scene_manager = SceneManager::wait_attach(&process).await;

                let mut state = Watchers::new();
                state.init(&process, &scene_manager).await;

                loop {
                    settings.update();
                    state.update(&process, &scene_manager);

                    if let Some(igt) = state.game_time(&settings) {
                        timer::set_game_time(igt);
                    }

                    if state.should_reset() {
                        timer::reset();
                    }
                    if state.should_start(&settings) {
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

                    if let Some(scene) = state.scene.pair {
                        timer::set_variable("scene", &format!("{:?}", *scene));
                        timer::set_variable("level index", &format!("{:?}", scene.level_index()));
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
    scene: Watcher<SuperliminalScene>,

    cs_manager_instance: Option<Address>,
    cs_manager_class: Option<SaveAndCheckpointManagerBinding>,
    save_game_class: Option<SaveGameStateBinding>,
}

impl Watchers {
    fn new() -> Self {
        Self {
            cs_manager: Watcher::new(),
            save_game: Watcher::new(),
            scene: Watcher::new(),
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
            self.scene
                .update(Some(SuperliminalScene::from_string(scene_name)));
        }
    }

    fn should_start(&self, settings: &Settings) -> bool {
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

        // IL mode: start on entering level (except induction)
        let is_il = settings.mode == Mode::IndividualLevel;
        let li_gt_0 = self
            .scene
            .pair
            .is_some_and(|scene| scene.check(|scene| scene.level_index().is_some_and(|i| i > 0)));
        if self.scene.pair.is_some_and(|p| p.changed()) {
            print_message(&format!("{}, {}", is_il, li_gt_0));
        }
        if settings.mode == Mode::IndividualLevel
            && self.scene.pair.is_some_and(|scene| {
                scene.check(|scene| scene.level_index().is_some_and(|i| i > 0))
            })
        {
            return true;
        }
        return false;
    }

    fn should_split(&self) -> bool {
        if let Some(cs_manager) = self.cs_manager.pair
            && let Some(scene_name) = &self.scene.pair
        {
            if **scene_name != SuperliminalScene::MainMenu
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
        if let Some(scene_name) = &self.scene.pair
            && scene_name.changed_to(&SuperliminalScene::MainMenu)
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

    fn game_time(&self, settings: &Settings) -> Option<Duration> {
        if settings.mode == Mode::IndividualLevel {
            return None;
        }
        self.cs_manager
            .pair
            .map(|m| Duration::seconds_f64(m.elapsed_time))
    }

    fn is_loading(&self) -> bool {
        self.scene
            .pair
            .as_ref()
            .is_some_and(|s| **s == SuperliminalScene::Loading)
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum SuperliminalScene {
    MainMenu,
    Loading,
    Level(u8),
    Unknown,
}
impl SuperliminalScene {
    fn from_string(value: String) -> Self {
        match value.as_str() {
            "StartScreen_Live" => Self::MainMenu,
            "TestChamber_Live" => Self::Level(0),
            "Optical_Live" => Self::Level(1),
            "Cubism_Live" => Self::Level(2),
            "Horror_Live" => Self::Level(3),
            "Clone_Live" => Self::Level(4),
            "Portal_Live" => Self::Level(5),
            "Chase_Live" => Self::Level(6),
            "Astral_Live" => Self::Level(7),
            "EndingMontage_Live" => Self::Level(8),
            _ if value.starts_with("LoadScene") => Self::Loading,
            _ => Self::Unknown,
        }
    }

    pub fn level_index(&self) -> Option<u8> {
        match self {
            Self::Level(i) => Some(*i),
            _ => None,
        }
    }
}

#[derive(Gui)]
struct Settings {
    /// Mode
    mode: Mode,
}

#[derive(Gui, PartialEq, Eq)]
enum Mode {
    /// Full Game
    #[default]
    FullGame,
    /// Individual Level
    IndividualLevel,
}
