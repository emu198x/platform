//! The window asks before it loses a tape or disk that has not been exported.

use super::*;
use emu198x_shell::{
    ButtonInputMap, CapabilitySet, ClockDesc, ClockRate, Family, FramePacket, MachineError,
    MachineId, MachineProfile, MachineTime, MediaSlot, PixelFormat, ProfileId, Region, StopReason,
    WritebackPolicy,
};
use std::time::Duration;

/// Media this machine will not take.
pub(super) const REFUSED: &[u8] = b"refused";

/// A machine with one tape and one disk drive, each holding some bytes.
pub(super) struct Saver {
    profile: MachineProfile,
    time: MachineTime,
    tape: Vec<u8>,
    pub(super) disk: Vec<u8>,
}

impl Saver {
    pub(super) fn new() -> Self {
        let slot = |id: &'static str, name: &'static str, kind| {
            MediaSlot::new(id, name, kind, false, WritebackPolicy::InMemoryOnly)
        };
        Self {
            profile: MachineProfile {
                machine_id: MachineId::from("saver"),
                profile_id: ProfileId::from("saver-unexported-test"),
                display_name: "Saver".into(),
                family: Family::Spectrum,
                region: Region::Pal,
                release_year: 1982,
                summary: "test".into(),
                clock: ClockDesc::new("master-cycle", ClockRate::from_hz(1_000)),
                firmware: Vec::new(),
                media_slots: vec![
                    slot("tape-1", "Tape Deck", MediaKind::Tape),
                    slot("drive-8", "Disk Drive 8", MediaKind::Disk),
                ],
                capabilities: CapabilitySet::new(),
            },
            time: MachineTime::default(),
            tape: Vec::new(),
            disk: vec![0],
        }
    }

    fn slot(&mut self, id: &str) -> &mut Vec<u8> {
        if id == "tape-1" {
            &mut self.tape
        } else {
            &mut self.disk
        }
    }
}

impl MachineCore for Saver {
    fn profile(&self) -> &MachineProfile {
        &self.profile
    }
    fn time(&self) -> MachineTime {
        self.time
    }
    fn reset(&mut self, _: ResetKind) {
        // The tape stays in; the disk does not.
        self.disk.clear();
    }
    fn load_media(&mut self, media: &MediaSet<'_>) -> Result<(), MachineError> {
        for image in &media.images {
            if image.bytes == REFUSED {
                return Err(MachineError::InvalidMedia {
                    slot: image.slot.to_string(),
                    reason: "refused".to_owned(),
                });
            }
            *self.slot(&image.slot) = image.bytes.to_vec();
        }
        Ok(())
    }
    fn eject_media(&mut self, slot: &str) -> Result<(), MachineError> {
        self.slot(slot).clear();
        Ok(())
    }
    fn snapshot(&self) -> Result<Vec<u8>, MachineError> {
        Ok(Vec::new())
    }
    fn restore(&mut self, _: &[u8]) -> Result<(), MachineError> {
        Ok(())
    }
    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::new()
    }
    fn run_frame(&mut self, host: &mut HostIo<'_>) -> Result<RunResult, MachineError> {
        host.frame_sink.push_frame(FramePacket {
            timestamp: self.time,
            signal: None,
            format: PixelFormat::Indexed8,
            width: 1,
            height: 1,
            palette: Some(&[0, 0xFFFF_FFFF]),
            pixels: &[1],
        })?;
        Ok(RunResult::new(self.time, StopReason::ReachedTarget))
    }
    fn run_until(
        &mut self,
        target: MachineTime,
        host: &mut HostIo<'_>,
    ) -> Result<RunResult, MachineError> {
        self.time = target;
        self.run_frame(host)
    }
}

struct SaverUi;

impl UiSystem for SaverUi {
    type Runtime = Saver;
    fn window_title(&self) -> String {
        "Saver".to_owned()
    }
    fn framebuffer_size(&self, _: &Saver) -> (u32, u32) {
        (1, 1)
    }
    fn frame_ticks(&self, _: &Saver) -> u64 {
        20
    }
    fn frame_duration(&self, _: &Saver) -> Duration {
        Duration::from_millis(20)
    }
    fn button_map(&self) -> &'static ButtonInputMap {
        const EMPTY: ButtonInputMap = ButtonInputMap::new(&[]);
        &EMPTY
    }
    fn tape_export_filter(&self) -> Option<(&'static str, &'static str)> {
        Some(("Tape", "tap"))
    }
    fn export_tape(&self, runtime: &Saver) -> Result<Vec<u8>, String> {
        (!runtime.tape.is_empty())
            .then(|| runtime.tape.clone())
            .ok_or_else(|| "nothing recorded".to_owned())
    }
    fn blank_media(&self, slot: &str) -> Option<Vec<u8>> {
        Some(if slot == "tape-1" { vec![] } else { vec![0] })
    }
    fn exports_disk(&self, slot: &str) -> bool {
        slot == "drive-8"
    }
    fn export_disk(&self, runtime: &Saver, _: &str) -> Result<(Vec<u8>, &'static str), String> {
        (!runtime.disk.is_empty())
            .then(|| (runtime.disk.clone(), "d64"))
            .ok_or_else(|| "no disk".to_owned())
    }
    fn keeps_media(&self, slot: &str, event: MediaEvent) -> bool {
        slot == "tape-1" && event == MediaEvent::Reset
    }
    fn load_state_file(&mut self, runtime: &mut Saver, _: &Path) -> Result<(), String> {
        runtime.disk = vec![9];
        Ok(())
    }
}

/// Answers every question the same way and keeps what it was asked.
#[derive(Default)]
pub(super) struct Answers {
    agree: bool,
    asked: Vec<String>,
    pub(super) told: Vec<String>,
    /// Each state the menu was given for fast-forwarding a tape.
    pub(super) fast_forward: Vec<bool>,
    /// Each variant the menu was told to mark.
    pub(super) variants: Vec<String>,
    save_to: Option<PathBuf>,
}

impl Shell for Answers {
    fn set_title(&mut self, _: &str) {}
    fn request_redraw(&mut self) {}
    fn request_picture_size(&mut self, _: f64, _: f64) {}
    fn framebuffer_resized(&mut self, _: u32, _: u32) -> Result<(), UiError> {
        Ok(())
    }
    fn reset_video_history(&mut self) {}
    fn sync_menu(&mut self, change: MenuSync<'_>) {
        match change {
            MenuSync::Turbo(armed) => self.fast_forward.push(armed),
            MenuSync::Variant(id) => self.variants.push(id.to_owned()),
            _ => {}
        }
    }
    fn pick_file(&mut self, _: &str, _: FileFilter<'_>) -> Option<PathBuf> {
        None
    }
    fn pick_save_file(&mut self, _: &str, _: &str, _: FileFilter<'_>, _: bool) -> Option<PathBuf> {
        self.save_to.take()
    }
    fn message(&mut self, _: &str, _: Notice, text: &str) {
        self.told.push(text.to_owned());
    }
    fn confirm(&mut self, _: &str, text: &str, _: &str) -> bool {
        self.asked.push(text.to_owned());
        self.agree
    }
}

fn core() -> HostCore<SaverUi> {
    HostCore::new(
        SaverUi,
        Runner::new(Saver::new(), false),
        1,
        VideoFilter::Raw,
    )
}

const DRIVE: Cow<'static, str> = Cow::Borrowed("drive-8");
const TAPE: Cow<'static, str> = Cow::Borrowed("tape-1");

fn eject(slot: Cow<'static, str>) -> AppCommand {
    AppCommand::Eject { slot }
}

fn blank(slot: Cow<'static, str>, kind: MediaKind) -> AppCommand {
    AppCommand::InsertBlank { slot, kind }
}

#[test]
fn nothing_saved_means_nothing_asked() {
    let mut core = core();
    let mut shell = Answers::default();
    for command in [
        AppCommand::Reset,
        blank(DRIVE, MediaKind::Disk),
        blank(TAPE, MediaKind::Tape),
        eject(DRIVE),
        eject(TAPE),
        AppCommand::Quit,
    ] {
        core.handle_command(&mut shell, command).expect("command");
    }
    assert!(shell.asked.is_empty(), "{:?}", shell.asked);
    assert!(core.quit_requested());
}

#[test]
fn cancel_keeps_the_disk_and_discard_loses_it() {
    for command in [
        AppCommand::Reset,
        eject(DRIVE),
        blank(DRIVE, MediaKind::Disk),
    ] {
        let mut core = core();
        let mut shell = Answers::default();
        core.runner.runtime.disk = vec![0, 1];
        core.handle_command(&mut shell, command.clone())
            .expect("cancelled");
        assert_eq!(core.runner.runtime.disk, [0, 1], "{command:?}");
        assert_eq!(shell.asked.len(), 1, "{command:?}");
        assert!(shell.asked[0].contains("the disk in Disk Drive 8"));
        shell.agree = true;
        core.handle_command(&mut shell, command.clone())
            .expect("discarded");
        assert_ne!(core.runner.runtime.disk, [0, 1], "{command:?}");
        // What replaced it is not unexported work.
        core.handle_command(&mut shell, AppCommand::Quit)
            .expect("quit");
        assert_eq!(shell.asked.len(), 2, "{command:?}");
    }
}

#[test]
fn quitting_asks_about_everything_and_cancel_keeps_the_window() {
    let mut core = core();
    let mut shell = Answers::default();
    core.runner.runtime.disk = vec![0, 1];
    core.runner.runtime.tape = vec![1];
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert!(!core.quit_requested());
    assert!(shell.asked[0].contains("the tape and the disk in Disk Drive 8"));
    shell.agree = true;
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert!(core.quit_requested());
}

#[test]
fn a_reset_that_keeps_the_tape_does_not_ask_but_does_not_forget() {
    let mut core = core();
    let mut shell = Answers::default();
    core.runner.runtime.tape = vec![1];
    core.handle_command(&mut shell, AppCommand::Reset)
        .expect("reset");
    assert!(shell.asked.is_empty());
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert_eq!(shell.asked.len(), 1);
}

#[test]
fn an_exported_disk_can_go_until_it_changes_again() {
    let mut core = core();
    let mut shell = Answers::default();
    core.runner.runtime.disk = vec![0, 1];
    // The picker is cancelled, so nothing was exported.
    core.handle_command(&mut shell, AppCommand::ExportDisk { slot: DRIVE })
        .expect("export");
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert_eq!(shell.asked.len(), 1);

    let path = std::env::temp_dir().join(format!("emu198x-unexported-{}.d64", std::process::id()));
    let _ = std::fs::remove_file(&path);
    shell.save_to = Some(path.clone());
    core.handle_command(&mut shell, AppCommand::ExportDisk { slot: DRIVE })
        .expect("export");
    assert_eq!(std::fs::read(&path).expect("exported"), [0, 1]);
    let _ = std::fs::remove_file(&path);
    core.runner.runtime.disk.push(2);
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert_eq!(shell.asked.len(), 2);
    core.runner.runtime.disk.pop();
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert_eq!(shell.asked.len(), 2);
    assert!(core.quit_requested());
}

#[test]
fn opening_a_state_asks_and_its_own_disk_counts_as_kept() {
    let mut core = core();
    let mut shell = Answers::default();
    core.runner.runtime.disk = vec![0, 1];
    let path = Path::new("any.state");
    core.load_state_file(&mut shell, path).expect("cancelled");
    assert_eq!(core.runner.runtime.disk, [0, 1]);
    shell.agree = true;
    core.load_state_file(&mut shell, path).expect("opened");
    assert_eq!(core.runner.runtime.disk, [9]);
    core.handle_command(&mut shell, AppCommand::Quit)
        .expect("quit");
    assert_eq!(shell.asked.len(), 2);
}
