#![no_std]
mod util;

extern crate alloc;

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

use asr::{
    future::{next_tick, retry},
    game_engine::unity::{
        mono::{Class, Module},
        scene_manager::SceneManager,
    },
    time::Duration,
    timer::{self},
    watcher::{Pair, Watcher},
    Address, Process,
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
                let mut cs_manager = Watcher::new();

                let module = Module::wait_attach_auto_detect(&process).await;
                let image = module.wait_get_default_image(&process).await;
                let scene_manager = SceneManager::wait_attach(&process).await;

                let cs_manager_class =
                    SaveAndCheckpointManager::bind(&process, &module, &image).await;
                let cs_manager_instance =
                    SaveAndCheckpointManager::wait_get_static_instance(&process, &scene_manager)
                        .await;

                loop {
                    cs_manager.update(cs_manager_class.read(&process, cs_manager_instance).ok());
                    if let Some(Pair { old, current }) = cs_manager.pair {
                        timer::set_game_time(Duration::seconds_f64(current.elapsed_time));

                        // Start when IGT starts counting
                        if !old.is_counting_time_overall && current.is_counting_time_overall {
                            timer::start();
                        }

                        // Split on level transition
                        if old.is_counting_time_this_scene && !current.is_counting_time_this_scene {
                            timer::split();
                        }

                        // Split on clicking the retrospect alarm clock
                        if !old.is_timer_frozen && current.is_timer_frozen {
                            timer::split();
                        }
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
}
