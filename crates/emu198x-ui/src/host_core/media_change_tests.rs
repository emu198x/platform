//! The window tells a system before and after it changes the media, and before
//! it loads a state.

use super::unexported_tests::{Answers, REFUSED, Saver};
use super::*;
use emu198x_shell::ButtonInputMap;
use std::sync::atomic::{AtomicU64, Ordering};

const DRIVE: &str = "drive-8";

/// Notes each call, with what the drive held at the time.
#[derive(Default)]
struct Notes {
    calls: Vec<(&'static str, Vec<u8>, Option<PathBuf>)>,
    fail_changing: bool,
    fail_changed: bool,
    tape_playing: bool,
    fast_forward: bool,
    /// Whether a disk starting with a 5 needs the slower machine.
    follows_disk: bool,
    slow: bool,
}

impl UiSystem for Notes {
    type Runtime = Saver;
    fn window_title(&self) -> String {
        "Notes".to_owned()
    }
    fn framebuffer_size(&self, _: &Saver) -> (u32, u32) {
        (1, 1)
    }
    fn frame_ticks(&self, _: &Saver) -> u64 {
        if self.slow { 40 } else { 20 }
    }
    fn frame_duration(&self, _: &Saver) -> Duration {
        Duration::from_millis(if self.slow { 40 } else { 20 })
    }
    fn current_variant(&self) -> Option<Cow<'static, str>> {
        Some(Cow::Borrowed(if self.slow { "slow" } else { "fast" }))
    }
    fn button_map(&self) -> &'static ButtonInputMap {
        const EMPTY: ButtonInputMap = ButtonInputMap::new(&[]);
        &EMPTY
    }
    fn tape_playing(&self, _: &Saver) -> bool {
        self.tape_playing
    }
    fn starts_fast_forwarding_tape(&self) -> bool {
        self.fast_forward
    }
    fn blank_media(&self, _: &str) -> Option<Vec<u8>> {
        Some(vec![0])
    }
    fn media_changing(&mut self, runtime: &mut Saver, slot: &str) -> Result<(), String> {
        assert_eq!(slot, DRIVE);
        self.calls.push(("changing", runtime.disk.clone(), None));
        if self.fail_changing {
            return Err("the save folder is read-only".to_owned());
        }
        Ok(())
    }
    fn state_loading(&mut self, runtime: &mut Saver) -> Result<(), String> {
        self.calls.push(("loading", runtime.disk.clone(), None));
        if self.fail_changing {
            return Err("the save folder is read-only".to_owned());
        }
        Ok(())
    }
    fn load_state_file(&mut self, runtime: &mut Saver, _: &Path) -> Result<(), String> {
        runtime.disk = vec![9];
        Ok(())
    }
    fn media_changed(
        &mut self,
        runtime: &mut Saver,
        slot: &str,
        path: Option<&Path>,
    ) -> Result<(), String> {
        assert_eq!(slot, DRIVE);
        self.calls
            .push(("changed", runtime.disk.clone(), path.map(Path::to_owned)));
        self.slow = self.follows_disk && runtime.disk.first() == Some(&5);
        if self.fail_changed {
            return Err("the save file is damaged".to_owned());
        }
        Ok(())
    }
}

fn core(system: Notes) -> HostCore<Notes> {
    let mut core = HostCore::new(
        system,
        Runner::new(Saver::new(), false),
        1,
        VideoFilter::Raw,
    );
    core.runner.runtime.disk = vec![1];
    core
}

/// A file to open, removed afterwards.
struct File(PathBuf);

impl File {
    fn new(bytes: &[u8]) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "emu198x-media-change-{}-{}.d64",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).expect("write media");
        Self(path)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open(core: &mut HostCore<Notes>, shell: &mut Answers, path: &Path) {
    core.load_media_file(shell, path, DRIVE, MediaKind::Disk)
        .expect("open");
}

fn eject() -> AppCommand {
    AppCommand::Eject { slot: DRIVE.into() }
}

fn blank() -> AppCommand {
    AppCommand::InsertBlank {
        slot: DRIVE.into(),
        kind: MediaKind::Disk,
    }
}

#[test]
fn a_system_hears_before_and_after_each_change() {
    let file = File::new(&[2]);
    let mut core = core(Notes::default());
    let mut shell = Answers::default();
    open(&mut core, &mut shell, &file.0);
    core.handle_command(&mut shell, eject()).expect("eject");
    core.handle_command(&mut shell, blank()).expect("blank");
    assert_eq!(
        core.system.calls,
        [
            ("changing", vec![1], None),
            ("changed", vec![2], Some(file.0.clone())),
            ("changing", vec![2], None),
            ("changed", vec![], None),
            ("changing", vec![], None),
            ("changed", vec![0], None),
        ]
    );
    assert!(shell.told.is_empty(), "{:?}", shell.told);
}

#[test]
fn a_system_that_cannot_save_keeps_its_media_and_the_user_is_told() {
    let file = File::new(&[2]);
    let mut core = core(Notes {
        fail_changing: true,
        ..Notes::default()
    });
    let mut shell = Answers::default();
    open(&mut core, &mut shell, &file.0);
    core.handle_command(&mut shell, eject()).expect("eject");
    core.handle_command(&mut shell, blank()).expect("blank");
    assert_eq!(core.runner.runtime.disk, [1]);
    assert_eq!(core.system.calls, vec![("changing", vec![1], None); 3]);
    assert_eq!(shell.told.len(), 3);
    for text in &shell.told {
        assert!(text.contains("the save folder is read-only"), "{text}");
        assert!(text.contains("has not been changed"), "{text}");
    }
}

#[test]
fn a_refused_change_is_not_reported_as_made() {
    let refused = File::new(REFUSED);
    let mut core = core(Notes::default());
    let mut shell = Answers::default();
    open(&mut core, &mut shell, &refused.0);
    open(&mut core, &mut shell, Path::new("absent.d64"));
    assert_eq!(core.runner.runtime.disk, [1]);
    assert_eq!(core.system.calls, vec![("changing", vec![1], None); 2]);
    assert_eq!(shell.told.len(), 2);
}

#[test]
fn a_save_that_cannot_be_loaded_is_reported_and_the_media_stays_in() {
    let file = File::new(&[2]);
    let mut core = core(Notes {
        fail_changed: true,
        ..Notes::default()
    });
    let mut shell = Answers::default();
    open(&mut core, &mut shell, &file.0);
    assert_eq!(core.runner.runtime.disk, [2]);
    assert_eq!(shell.told, ["the save file is damaged"]);
}

#[test]
fn a_system_hears_before_a_state_replaces_the_machine() {
    let file = File::new(&[2]);
    let mut core = core(Notes::default());
    let mut shell = Answers::default();
    core.load_state_file(&mut shell, &file.0).expect("open");
    assert_eq!(core.runner.runtime.disk, [9]);
    core.quick_load_from(&mut shell, Some(file.0.clone()))
        .expect("quick load");
    assert_eq!(
        core.system.calls,
        [("loading", vec![1], None), ("loading", vec![9], None)]
    );
    core.quick_load_from(&mut shell, Some("absent.state".into()))
        .expect("no state");
    assert_eq!(core.system.calls.len(), 2, "nothing to load");
}

#[test]
fn a_system_that_cannot_save_stops_a_state_loading() {
    let file = File::new(&[2]);
    let mut core = core(Notes {
        fail_changing: true,
        ..Notes::default()
    });
    let mut shell = Answers::default();
    core.quick_load_from(&mut shell, Some(file.0.clone()))
        .expect("quick load");
    core.load_state_file(&mut shell, &file.0).expect("open");
    assert_eq!(core.runner.runtime.disk, [1]);
    assert_eq!(shell.told.len(), 2);
    for text in &shell.told {
        assert!(text.contains("the save folder is read-only"), "{text}");
        assert!(text.contains("has not been loaded"), "{text}");
    }
}

#[test]
fn a_tape_can_fast_forward_from_the_start() {
    for (tape_playing, fast_forward, races) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
    ] {
        let mut shell = Answers::default();
        let mut core = core(Notes {
            tape_playing,
            fast_forward,
            ..Notes::default()
        });
        for _ in 0..2 {
            let wake = core.tick(&mut shell).expect("tick");
            assert_eq!(matches!(wake, Wake::Now), races);
        }
        // The menu hears once, and can still turn it off.
        assert_eq!(shell.fast_forward, vec![true; usize::from(fast_forward)]);
        core.handle_command(&mut shell, AppCommand::ToggleTurbo)
            .expect("toggle");
        assert_eq!(shell.fast_forward.last(), Some(&!fast_forward));
    }
}

#[test]
fn the_window_keeps_up_with_a_machine_its_media_changed() {
    let (slow, fast) = (File::new(&[5]), File::new(&[2]));
    let mut shell = Answers::default();
    let mut core = core(Notes {
        follows_disk: true,
        ..Notes::default()
    });
    let slices = u64::from(core.system.input_slices_per_frame());
    let pace = |core: &HostCore<Notes>| {
        (
            core.slice_ticks * slices,
            core.slice_duration * slices as u32,
        )
    };
    open(&mut core, &mut shell, &slow.0);
    assert_eq!(pace(&core), (40, Duration::from_millis(40)));
    assert_eq!(shell.variants, ["slow"]);
    // The same machine again leaves the menu alone.
    open(&mut core, &mut shell, &slow.0);
    assert_eq!(shell.variants, ["slow"]);
    open(&mut core, &mut shell, &fast.0);
    assert_eq!(pace(&core), (20, Duration::from_millis(20)));
    assert_eq!(shell.variants, ["slow", "fast"]);
}
