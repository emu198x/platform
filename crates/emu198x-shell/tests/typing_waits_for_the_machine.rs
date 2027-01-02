//! `type_string` on a machine whose ROM reads the keyboard only while it waits
//! for a key, as the CoCo's does: a key pressed while it stores a line is lost
//! (emu198x#3211).

use std::collections::BTreeSet;

use emu198x_shell::{
    CapabilitySet, ClockDesc, ClockRate, Family, FramePacket, HeadlessSession, HostIo, InputEvent,
    KeyTiming, KeyboardTarget, MachineCore, MachineError, MachineId, MachineProfile, MachineTime,
    MediaSet, PixelFormat, ProfileId, Region, ResetKind, RunResult, STANDARD_KEY_TIMING,
    ScriptObservation, ScriptStep, StandardKeyboard, StopReason,
};

const FRAME: u64 = 1_000;

fn knows_name(name: &str) -> bool {
    name == "enter" || (name.len() == 1 && name.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Frames this ROM spends storing a line of `length` characters.
const fn storing(length: u32) -> u32 {
    6 + length / 2
}

static UNTOLD: StandardKeyboard = StandardKeyboard::new(STANDARD_KEY_TIMING, knows_name);
static TOLD: StandardKeyboard =
    StandardKeyboard::new(STANDARD_KEY_TIMING, knows_name).with_catch_up(catch_up);

fn catch_up(ch: char, line_length: u32) -> u32 {
    if ch == '\n' { storing(line_length) } else { 0 }
}

struct Polled {
    profile: MachineProfile,
    time: MachineTime,
    keyboard: &'static StandardKeyboard,
    down: BTreeSet<String>,
    /// The key the ROM last read, which must come up before it counts again.
    held: Option<String>,
    line: String,
    lines: Vec<String>,
    busy_frames: u32,
}

impl Polled {
    fn new(keyboard: &'static StandardKeyboard) -> Self {
        Self {
            profile: MachineProfile {
                machine_id: MachineId::from("polled"),
                profile_id: ProfileId::from("polled"),
                display_name: "Polled".into(),
                family: Family::Spectrum,
                region: Region::Pal,
                release_year: 1980,
                summary: "reads keys only while it waits for one".into(),
                clock: ClockDesc::new("master-cycle", ClockRate::from_hz(50 * FRAME)),
                firmware: Vec::new(),
                media_slots: Vec::new(),
                capabilities: CapabilitySet::new(),
            },
            time: MachineTime::default(),
            keyboard,
            down: BTreeSet::new(),
            held: None,
            line: String::new(),
            lines: Vec::new(),
            busy_frames: 0,
        }
    }

    fn poll(&mut self) {
        if self.busy_frames > 0 {
            self.busy_frames -= 1;
            return;
        }
        let key = self.down.first().cloned();
        if key == self.held {
            return;
        }
        self.held = key;
        match self.held.as_deref() {
            Some("enter") => {
                self.busy_frames = storing(self.line.len() as u32);
                self.lines.push(std::mem::take(&mut self.line));
            }
            Some(key) => self.line.push_str(key),
            None => {}
        }
    }
}

impl MachineCore for Polled {
    fn profile(&self) -> &MachineProfile {
        &self.profile
    }
    fn time(&self) -> MachineTime {
        self.time
    }
    fn reset(&mut self, _kind: ResetKind) {
        self.busy_frames = 0;
    }
    fn load_media(&mut self, _media: &MediaSet<'_>) -> Result<(), MachineError> {
        Ok(())
    }
    fn run_frame(&mut self, host: &mut HostIo<'_>) -> Result<RunResult, MachineError> {
        self.run_until(self.time.saturating_add(FRAME), host)
    }
    fn run_until(
        &mut self,
        target: MachineTime,
        host: &mut HostIo<'_>,
    ) -> Result<RunResult, MachineError> {
        for event in host.input_events {
            if let InputEvent::Key { name, pressed } = event {
                if *pressed {
                    self.down.insert(name.to_string());
                } else {
                    self.down.remove(name.as_ref());
                }
            }
        }
        self.poll();
        self.time = target;
        host.frame_sink.push_frame(FramePacket {
            signal: None,
            timestamp: target,
            format: PixelFormat::Indexed8,
            width: 1,
            height: 1,
            palette: Some(&[0x0000_00FF]),
            pixels: &[0],
        })?;
        Ok(RunResult::new(target, StopReason::ReachedTarget))
    }
    fn snapshot(&self) -> Result<Vec<u8>, MachineError> {
        Ok(Vec::new())
    }
    fn restore(&mut self, _bytes: &[u8]) -> Result<(), MachineError> {
        Ok(())
    }
    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::new()
    }
    fn keyboard_target(&self) -> Option<&dyn KeyboardTarget> {
        Some(self.keyboard)
    }
}

type Session = HeadlessSession<Polled>;

fn session(keyboard: &'static StandardKeyboard) -> Session {
    HeadlessSession::new(Polled::new(keyboard), FRAME)
}

fn type_text(session: &mut Session, text: &str, settle_frames: Option<u32>) {
    let step = ScriptStep::TypeString {
        text: text.to_owned(),
        hold_frames: None,
        settle_frames,
    };
    match step.execute_collect(session).expect("types") {
        Some(ScriptObservation::TypeString { chars_typed, .. }) => {
            assert_eq!(chars_typed as usize, text.len());
        }
        other => panic!("expected TypeString, got {other:?}"),
    }
}

const PROGRAM: [&str; 3] = [
    "10abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
    "20abc",
    "30abcdefghijklmnopqrstuvwxyz",
];

/// The fault: the machine is still storing the first line when `2` goes down.
#[test]
fn a_keyboard_that_does_not_say_it_is_slow_loses_keys() {
    let mut session = session(&UNTOLD);
    type_text(&mut session, &(PROGRAM.join("\n") + "\n"), None);
    assert_ne!(session.machine().lines, PROGRAM);
}

#[test]
fn every_line_arrives_when_the_keyboard_says_how_long_to_wait() {
    let mut session = session(&TOLD);
    type_text(&mut session, &(PROGRAM.join("\n") + "\n"), None);
    assert_eq!(session.machine().lines, PROGRAM);
}

/// A script may type one line per step, with no settle at all, or press
/// Return as a step of its own.
#[test]
fn the_wait_carries_over_to_the_next_step() {
    let mut by_line = session(&TOLD);
    for line in PROGRAM {
        type_text(&mut by_line, &format!("{line}\n"), Some(0));
    }
    assert_eq!(by_line.machine().lines, PROGRAM);

    let mut by_key = session(&TOLD);
    for line in PROGRAM {
        type_text(&mut by_key, line, Some(0));
        ScriptStep::PressKey {
            key: "Enter".to_owned(),
            hold_frames: None,
        }
        .execute_collect(&mut by_key)
        .expect_err("names are the machine's own, in lower case here");
        ScriptStep::PressKey {
            key: "enter".to_owned(),
            hold_frames: None,
        }
        .execute_collect(&mut by_key)
        .expect("presses");
    }
    assert_eq!(by_key.machine().lines, PROGRAM);
}

/// Time already spent counts, so a script that waits for itself is no slower,
/// and nothing waits after the last key.
#[test]
fn only_a_key_that_would_be_early_waits() {
    let frames = |keyboard, settle| {
        let mut session = session(keyboard);
        type_text(&mut session, "run\n", Some(settle));
        let after_return = session.time().0 / FRAME;
        type_text(&mut session, "a", Some(0));
        (after_return, session.time().0 / FRAME)
    };
    let KeyTiming {
        default_hold_frames: hold,
        inter_key_settle_frames: gap,
        ..
    } = STANDARD_KEY_TIMING;
    let key = u64::from(hold + gap);
    assert_eq!(frames(&UNTOLD, 0), (4 * key, 5 * key));
    assert_eq!(frames(&TOLD, 0), (4 * key, 5 * key + u64::from(storing(3))));
    assert_eq!(frames(&TOLD, 40), (4 * key + 40, 5 * key + 40));
}

#[test]
fn a_reset_forgets_the_line_being_stored() {
    let mut session = session(&TOLD);
    type_text(&mut session, &format!("{}\n", PROGRAM[0]), Some(0));
    session.reset(ResetKind::Hard).expect("resets");
    let before = session.time().0;
    type_text(&mut session, "a", Some(0));
    assert_eq!((session.time().0 - before) / FRAME, 5);
}
