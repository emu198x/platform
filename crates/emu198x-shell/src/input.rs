//! Host-side input mapping helpers shared by native verifier shells.
//!
//! Machines consume stable [`InputEvent`] values. Native frontends can map
//! keyboards, physical gamepads, or any other host device into those same
//! events without teaching the emulated machine about host hardware.

use std::borrow::Cow;
use std::collections::HashSet;

use gilrs::{Axis, Button, EventType, Gilrs};

use crate::host::InputEvent;

const DEFAULT_AXIS_THRESHOLD: f32 = 0.5;
const NORMALIZED_AXIS_MAX: f32 = i16::MAX as f32;

/// A frontend-neutral host control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HostControl {
    /// Directional up.
    Up,
    /// Directional down.
    Down,
    /// Directional left.
    Left,
    /// Directional right.
    Right,
    /// Primary south face button.
    South,
    /// East face button.
    East,
    /// West face button.
    West,
    /// North face button.
    North,
    /// Start/menu button.
    Start,
    /// Select/back button.
    Select,
}

/// A frontend-neutral host analogue axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HostAxis {
    /// Left stick horizontal axis.
    LeftStickX,
    /// Left stick vertical axis, negative up and positive down.
    LeftStickY,
}

/// Target emulated button for one host control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonTarget {
    /// Target emulated port.
    pub port: u8,
    /// Stable emulated control name.
    pub name: &'static str,
}

impl ButtonTarget {
    /// Creates a target button mapping.
    #[must_use]
    pub const fn new(port: u8, name: &'static str) -> Self {
        Self { port, name }
    }
}

/// Target emulated analogue axis for one host axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisTarget {
    /// Target emulated port.
    pub port: u8,
    /// Stable emulated axis name.
    pub name: &'static str,
}

impl AxisTarget {
    /// Creates a target analogue axis mapping.
    #[must_use]
    pub const fn new(port: u8, name: &'static str) -> Self {
        Self { port, name }
    }
}

/// Converts frontend-neutral host controls into emulated button events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonInputMap {
    entries: &'static [(HostControl, ButtonTarget)],
}

impl ButtonInputMap {
    /// Creates a static button mapping.
    #[must_use]
    pub const fn new(entries: &'static [(HostControl, ButtonTarget)]) -> Self {
        Self { entries }
    }

    /// Returns the emulated target for a host control.
    #[must_use]
    pub fn target(&self, control: HostControl) -> Option<ButtonTarget> {
        self.entries
            .iter()
            .find_map(|(candidate, target)| (*candidate == control).then_some(*target))
    }

    /// Converts a host control state change into an emulated button event.
    #[must_use]
    pub fn event(&self, control: HostControl, pressed: bool) -> Option<InputEvent> {
        let target = self.target(control)?;
        Some(InputEvent::Button {
            port: target.port,
            name: Cow::Borrowed(target.name),
            pressed,
        })
    }
}

/// Converts frontend-neutral host axes into emulated analogue axis events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AxisInputMap {
    entries: &'static [(HostAxis, AxisTarget)],
}

impl AxisInputMap {
    /// Creates a static analogue axis mapping.
    #[must_use]
    pub const fn new(entries: &'static [(HostAxis, AxisTarget)]) -> Self {
        Self { entries }
    }

    /// Returns the emulated target for a host axis.
    #[must_use]
    pub fn target(&self, axis: HostAxis) -> Option<AxisTarget> {
        self.entries
            .iter()
            .find_map(|(candidate, target)| (*candidate == axis).then_some(*target))
    }

    /// Converts a host axis value into an emulated analogue axis event.
    #[must_use]
    pub fn event(&self, axis: HostAxis, value: f32) -> Option<InputEvent> {
        let target = self.target(axis)?;
        Some(InputEvent::Axis {
            port: target.port,
            name: Cow::Borrowed(target.name),
            value: normalize_axis_value(value),
        })
    }
}

/// Where one player's gamepad goes in the emulated machine.
#[derive(Clone, Copy, Debug)]
pub struct PlayerInputMap<'a> {
    /// The player's buttons, and stick directions without an axis target.
    pub buttons: &'a ButtonInputMap,
    /// The player's analogue axes.
    pub axes: &'a AxisInputMap,
}

impl<'a> PlayerInputMap<'a> {
    /// A player without analogue axes: a stick works as a d-pad.
    #[must_use]
    pub const fn digital(buttons: &'a ButtonInputMap) -> Self {
        const NO_AXES: &AxisInputMap = &AxisInputMap::new(&[]);
        Self {
            buttons,
            axes: NO_AXES,
        }
    }
}

/// Polls physical gamepads and emits mapped button events.
pub struct NativeGamepadInput {
    gilrs: Option<Gilrs>,
    pads: Pads,
}

impl NativeGamepadInput {
    /// Creates a gamepad poller. If the platform backend is unavailable, the
    /// poller becomes a no-op rather than failing shell startup.
    #[must_use]
    pub fn new() -> Self {
        Self {
            gilrs: Gilrs::new().ok(),
            pads: Pads::default(),
        }
    }

    /// Returns `true` when a physical gamepad backend is available.
    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.gilrs.is_some()
    }

    /// Drains pending host gamepad events into the supplied emulated event queue.
    pub fn drain_events(&mut self, map: &ButtonInputMap, output: &mut Vec<InputEvent>) {
        self.drain_players(&[PlayerInputMap::digital(map)], output);
    }

    /// Drains pending host gamepad events, preferring analogue axis mappings
    /// over thresholded button synthesis when an axis target is present.
    pub fn drain_events_with_axes(
        &mut self,
        button_map: &ButtonInputMap,
        axis_map: &AxisInputMap,
        output: &mut Vec<InputEvent>,
    ) {
        let player = PlayerInputMap {
            buttons: button_map,
            axes: axis_map,
        };
        self.drain_players(&[player], output);
    }

    /// Drains pending host gamepad events for several players.
    ///
    /// The first gamepad used is the first player, the second is the next, and
    /// so on. A gamepad beyond the last player joins the first one. Unplugging
    /// a gamepad releases what it held and leaves its place to the next one
    /// used.
    pub fn drain_players(&mut self, players: &[PlayerInputMap<'_>], output: &mut Vec<InputEvent>) {
        while let Some(event) = self.gilrs.as_mut().and_then(Gilrs::next_event) {
            if let Some(change) = PadChange::from_gilrs(event.event) {
                self.pads
                    .change(usize::from(event.id), change, players, output);
            }
        }
    }
}

/// The gamepad events used here, without the gilrs codes a test cannot make.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PadChange {
    Button(Button, bool),
    Axis(Axis, f32),
    Unplugged,
}

impl PadChange {
    fn from_gilrs(event: EventType) -> Option<Self> {
        Some(match event {
            EventType::ButtonPressed(button, _) => Self::Button(button, true),
            EventType::ButtonReleased(button, _) => Self::Button(button, false),
            EventType::AxisChanged(axis, value, _) => Self::Axis(axis, value),
            EventType::Disconnected => Self::Unplugged,
            _ => return None,
        })
    }
}

/// Something on a gamepad that is away from rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Held {
    Button(HostControl),
    Stick(HostControl),
    Axis(HostAxis),
}

/// Which player each gamepad is, and what each one holds. Gamepads are known
/// by number, because a test cannot make a `GamepadId`.
#[derive(Default)]
struct Pads {
    /// The gamepad in each place, in the order they were first used.
    places: Vec<Option<usize>>,
    held: HashSet<(usize, Held)>,
}

impl Pads {
    fn change(
        &mut self,
        pad: usize,
        change: PadChange,
        players: &[PlayerInputMap<'_>],
        output: &mut Vec<InputEvent>,
    ) {
        // Drift on a gamepad nobody has picked up does not make it a player.
        let used = match change {
            PadChange::Button(_, pressed) => pressed,
            PadChange::Axis(_, value) => value.abs() >= DEFAULT_AXIS_THRESHOLD,
            PadChange::Unplugged => false,
        };
        let place = if used {
            Some(self.take_place(pad))
        } else {
            self.places.iter().position(|&held| held == Some(pad))
        };
        let player = match place {
            Some(place) => players.get(place).or(players.first()),
            None if players.len() == 1 => players.first(),
            None => None,
        };

        if let Some(player) = player {
            match change {
                PadChange::Button(button, pressed) => {
                    if let Some(control) = map_gamepad_button(button) {
                        let key = (pad, Held::Button(control));
                        if pressed {
                            self.held.insert(key);
                        } else {
                            self.held.remove(&key);
                        }
                        output.extend(player.buttons.event(control, pressed));
                    }
                }
                PadChange::Axis(axis, value) => {
                    self.move_axis(pad, axis, downward_axis_value(axis, value), player, output);
                }
                PadChange::Unplugged => self.release_all(pad, player, output),
            }
        }
        if change == PadChange::Unplugged {
            for place in &mut self.places {
                if *place == Some(pad) {
                    *place = None;
                }
            }
        }
    }

    /// The gamepad's place, giving it the first empty one if it has none.
    fn take_place(&mut self, pad: usize) -> usize {
        if let Some(place) = self.places.iter().position(|&held| held == Some(pad)) {
            return place;
        }
        if let Some(place) = self.places.iter().position(Option::is_none) {
            self.places[place] = Some(pad);
            return place;
        }
        self.places.push(Some(pad));
        self.places.len() - 1
    }

    fn move_axis(
        &mut self,
        pad: usize,
        axis: Axis,
        value: f32,
        player: &PlayerInputMap<'_>,
        output: &mut Vec<InputEvent>,
    ) {
        if let Some(host_axis) = map_gamepad_analogue_axis(axis)
            && let Some(input) = player.axes.event(host_axis, value)
        {
            self.held.insert((pad, Held::Axis(host_axis)));
            output.push(input);
            return;
        }
        let Some((negative, positive)) = map_gamepad_axis(axis) else {
            return;
        };
        for (control, pressed) in [
            (negative, value <= -DEFAULT_AXIS_THRESHOLD),
            (positive, value >= DEFAULT_AXIS_THRESHOLD),
        ] {
            let key = (pad, Held::Stick(control));
            let changed = if pressed {
                self.held.insert(key)
            } else {
                self.held.remove(&key)
            };
            if changed {
                output.extend(player.buttons.event(control, pressed));
            }
        }
    }

    fn release_all(
        &mut self,
        pad: usize,
        player: &PlayerInputMap<'_>,
        output: &mut Vec<InputEvent>,
    ) {
        self.held.retain(|&(holder, held)| {
            if holder == pad {
                output.extend(match held {
                    Held::Button(control) | Held::Stick(control) => {
                        player.buttons.event(control, false)
                    }
                    Held::Axis(axis) => player.axes.event(axis, 0.0),
                });
            }
            holder != pad
        });
    }
}

impl Default for NativeGamepadInput {
    fn default() -> Self {
        Self::new()
    }
}

fn map_gamepad_button(button: Button) -> Option<HostControl> {
    Some(match button {
        Button::South => HostControl::South,
        Button::East => HostControl::East,
        Button::West => HostControl::West,
        Button::North => HostControl::North,
        Button::Start => HostControl::Start,
        Button::Select => HostControl::Select,
        Button::DPadUp => HostControl::Up,
        Button::DPadDown => HostControl::Down,
        Button::DPadLeft => HostControl::Left,
        Button::DPadRight => HostControl::Right,
        _ => return None,
    })
}

/// Turns a stick's vertical axis the way emulated machines count it, positive
/// down. gilrs reports positive up on every platform.
fn downward_axis_value(axis: Axis, value: f32) -> f32 {
    match axis {
        Axis::LeftStickY => -value,
        _ => value,
    }
}

fn map_gamepad_axis(axis: Axis) -> Option<(HostControl, HostControl)> {
    Some(match axis {
        Axis::LeftStickX => (HostControl::Left, HostControl::Right),
        Axis::LeftStickY => (HostControl::Up, HostControl::Down),
        _ => return None,
    })
}

fn map_gamepad_analogue_axis(axis: Axis) -> Option<HostAxis> {
    Some(match axis {
        Axis::LeftStickX => HostAxis::LeftStickX,
        Axis::LeftStickY => HostAxis::LeftStickY,
        _ => return None,
    })
}

fn normalize_axis_value(value: f32) -> i16 {
    let clamped = value.clamp(-1.0, 1.0);
    if clamped <= -1.0 {
        i16::MIN
    } else if clamped >= 1.0 {
        i16::MAX
    } else {
        (clamped * NORMALIZED_AXIS_MAX) as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_MAP: ButtonInputMap = ButtonInputMap::new(&[
        (HostControl::Up, ButtonTarget::new(2, "up")),
        (HostControl::Down, ButtonTarget::new(2, "down")),
        (HostControl::Left, ButtonTarget::new(2, "left")),
        (HostControl::Right, ButtonTarget::new(2, "right")),
        (HostControl::South, ButtonTarget::new(2, "fire")),
        (HostControl::East, ButtonTarget::new(2, "east")),
        (HostControl::West, ButtonTarget::new(2, "west")),
        (HostControl::North, ButtonTarget::new(2, "north")),
        (HostControl::Start, ButtonTarget::new(1, "start")),
        (HostControl::Select, ButtonTarget::new(1, "select")),
    ]);

    #[test]
    fn button_target_new_records_port_and_name() {
        let target = ButtonTarget::new(7, "thrust");
        assert_eq!(target.port, 7);
        assert_eq!(target.name, "thrust");
    }

    #[test]
    fn axis_target_new_records_port_and_name() {
        let target = AxisTarget::new(1, "x");
        assert_eq!(target.port, 1);
        assert_eq!(target.name, "x");
    }

    #[test]
    fn button_input_map_new_stores_entries() {
        const ENTRIES: &[(HostControl, ButtonTarget)] =
            &[(HostControl::South, ButtonTarget::new(0, "a"))];
        let map = ButtonInputMap::new(ENTRIES);
        assert_eq!(
            map.target(HostControl::South),
            Some(ButtonTarget::new(0, "a"))
        );
    }

    #[test]
    fn button_input_map_target_returns_each_mapped_control() {
        // Hits the find_map success path for every HostControl variant.
        for &(control, target) in [
            (HostControl::Up, ButtonTarget::new(2, "up")),
            (HostControl::Down, ButtonTarget::new(2, "down")),
            (HostControl::Left, ButtonTarget::new(2, "left")),
            (HostControl::Right, ButtonTarget::new(2, "right")),
            (HostControl::South, ButtonTarget::new(2, "fire")),
            (HostControl::East, ButtonTarget::new(2, "east")),
            (HostControl::West, ButtonTarget::new(2, "west")),
            (HostControl::North, ButtonTarget::new(2, "north")),
            (HostControl::Start, ButtonTarget::new(1, "start")),
            (HostControl::Select, ButtonTarget::new(1, "select")),
        ]
        .iter()
        {
            assert_eq!(TEST_MAP.target(control), Some(target));
        }
    }

    #[test]
    fn button_input_map_target_returns_none_for_empty_map() {
        const EMPTY: ButtonInputMap = ButtonInputMap::new(&[]);
        assert_eq!(EMPTY.target(HostControl::South), None);
    }

    #[test]
    fn button_map_emits_internal_button_event() {
        assert_eq!(
            TEST_MAP.event(HostControl::South, true),
            Some(InputEvent::Button {
                port: 2,
                name: Cow::Borrowed("fire"),
                pressed: true,
            })
        );
    }

    #[test]
    fn button_map_event_propagates_release_state() {
        assert_eq!(
            TEST_MAP.event(HostControl::Start, false),
            Some(InputEvent::Button {
                port: 1,
                name: Cow::Borrowed("start"),
                pressed: false,
            })
        );
    }

    #[test]
    fn button_map_ignores_unmapped_controls() {
        const SPARSE: ButtonInputMap =
            ButtonInputMap::new(&[(HostControl::Up, ButtonTarget::new(2, "up"))]);
        assert_eq!(SPARSE.event(HostControl::East, true), None);
    }

    #[test]
    fn axis_input_map_emits_normalized_axis_event() {
        const MAP: AxisInputMap = AxisInputMap::new(&[
            (HostAxis::LeftStickX, AxisTarget::new(1, "x")),
            (HostAxis::LeftStickY, AxisTarget::new(1, "y")),
        ]);

        assert_eq!(
            MAP.event(HostAxis::LeftStickX, 0.5),
            Some(InputEvent::Axis {
                port: 1,
                name: Cow::Borrowed("x"),
                value: 16_383,
            })
        );
        assert_eq!(
            MAP.event(HostAxis::LeftStickY, -1.5),
            Some(InputEvent::Axis {
                port: 1,
                name: Cow::Borrowed("y"),
                value: i16::MIN,
            })
        );
    }

    #[test]
    fn axis_input_map_ignores_unmapped_axes() {
        const SPARSE: AxisInputMap =
            AxisInputMap::new(&[(HostAxis::LeftStickX, AxisTarget::new(1, "x"))]);
        assert_eq!(SPARSE.event(HostAxis::LeftStickY, 0.0), None);
    }

    #[test]
    fn host_control_is_hashable_and_eq() {
        // HostControl is used as a HashMap key inside NativeGamepadInput; cover
        // the derived traits here so the public API surface is exercised.
        use std::collections::HashSet;
        let mut set: HashSet<HostControl> = HashSet::new();
        set.insert(HostControl::Up);
        set.insert(HostControl::Up);
        set.insert(HostControl::Down);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&HostControl::Up));
    }

    #[test]
    fn host_axis_is_hashable_and_eq() {
        use std::collections::HashSet;
        let mut set: HashSet<HostAxis> = HashSet::new();
        set.insert(HostAxis::LeftStickX);
        set.insert(HostAxis::LeftStickX);
        set.insert(HostAxis::LeftStickY);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&HostAxis::LeftStickX));
    }

    #[test]
    fn native_gamepad_input_new_constructs() {
        // Whether or not a backend is available depends on the host; both
        // branches return a usable value, so we just verify construction
        // does not panic and starts with no gamepad placed.
        let input = NativeGamepadInput::new();
        assert!(input.pads.places.is_empty() && input.pads.held.is_empty());
        // is_available reflects whatever Gilrs::new() returned.
        let _avail = input.is_available();
    }

    #[test]
    fn native_gamepad_input_default_matches_new() {
        let default = NativeGamepadInput::default();
        assert!(default.pads.places.is_empty() && default.pads.held.is_empty());
    }

    #[test]
    fn native_gamepad_input_is_available_false_when_backend_missing() {
        let mut input = NativeGamepadInput::new();
        // Force the no-backend path regardless of platform.
        input.gilrs = None;
        assert!(!input.is_available());
    }

    #[test]
    fn native_gamepad_input_is_available_true_when_backend_present() {
        // We can't construct a real Gilrs, but we can detect when one is
        // available on this host. If it is, exercise the true branch.
        let input = NativeGamepadInput::new();
        if input.gilrs.is_some() {
            assert!(input.is_available());
        }
    }

    #[test]
    fn drain_events_returns_immediately_without_backend() {
        let mut input = NativeGamepadInput::new();
        input.gilrs = None;
        let mut output = Vec::new();
        input.drain_events(&TEST_MAP, &mut output);
        assert!(output.is_empty());
    }

    #[test]
    fn drain_events_empty_queue_returns_when_backend_present() {
        // If a backend exists on the host, the inner gilrs.next_event() returns
        // None on an empty queue, hitting the second early-return arm. This
        // test is a no-op on hosts without a gamepad backend.
        let mut input = NativeGamepadInput::new();
        if input.gilrs.is_some() {
            let mut output = Vec::new();
            input.drain_events(&TEST_MAP, &mut output);
            // Output may legitimately contain events the host generated; we
            // only assert that drain_events returned without panicking.
            let _ = output.len();
        }
    }

    #[test]
    fn map_gamepad_button_covers_every_named_control() {
        assert_eq!(map_gamepad_button(Button::South), Some(HostControl::South));
        assert_eq!(map_gamepad_button(Button::East), Some(HostControl::East));
        assert_eq!(map_gamepad_button(Button::West), Some(HostControl::West));
        assert_eq!(map_gamepad_button(Button::North), Some(HostControl::North));
        assert_eq!(map_gamepad_button(Button::Start), Some(HostControl::Start));
        assert_eq!(
            map_gamepad_button(Button::Select),
            Some(HostControl::Select)
        );
        assert_eq!(map_gamepad_button(Button::DPadUp), Some(HostControl::Up));
        assert_eq!(
            map_gamepad_button(Button::DPadDown),
            Some(HostControl::Down)
        );
        assert_eq!(
            map_gamepad_button(Button::DPadLeft),
            Some(HostControl::Left)
        );
        assert_eq!(
            map_gamepad_button(Button::DPadRight),
            Some(HostControl::Right)
        );
    }

    #[test]
    fn map_gamepad_button_returns_none_for_unmapped_inputs() {
        // Cover the wildcard arm. Mode/Z/shoulder buttons are intentionally
        // unmapped because the abstract HostControl set doesn't include them.
        assert_eq!(map_gamepad_button(Button::Mode), None);
        assert_eq!(map_gamepad_button(Button::LeftTrigger), None);
        assert_eq!(map_gamepad_button(Button::LeftTrigger2), None);
        assert_eq!(map_gamepad_button(Button::RightTrigger), None);
        assert_eq!(map_gamepad_button(Button::RightTrigger2), None);
        assert_eq!(map_gamepad_button(Button::LeftThumb), None);
        assert_eq!(map_gamepad_button(Button::RightThumb), None);
        assert_eq!(map_gamepad_button(Button::C), None);
        assert_eq!(map_gamepad_button(Button::Z), None);
        assert_eq!(map_gamepad_button(Button::Unknown), None);
    }

    #[test]
    fn map_gamepad_axis_returns_pairs_for_left_stick() {
        assert_eq!(
            map_gamepad_axis(Axis::LeftStickX),
            Some((HostControl::Left, HostControl::Right))
        );
        assert_eq!(
            map_gamepad_axis(Axis::LeftStickY),
            Some((HostControl::Up, HostControl::Down))
        );
    }

    #[test]
    fn pushing_the_stick_up_is_negative() {
        // gilrs reports up as 1.0; the pair's negative control is Up.
        assert_eq!(downward_axis_value(Axis::LeftStickY, 1.0), -1.0);
        assert_eq!(downward_axis_value(Axis::LeftStickY, -1.0), 1.0);
        assert_eq!(downward_axis_value(Axis::LeftStickX, 1.0), 1.0);
    }

    #[test]
    fn map_gamepad_analogue_axis_returns_axes_for_left_stick() {
        assert_eq!(
            map_gamepad_analogue_axis(Axis::LeftStickX),
            Some(HostAxis::LeftStickX)
        );
        assert_eq!(
            map_gamepad_analogue_axis(Axis::LeftStickY),
            Some(HostAxis::LeftStickY)
        );
    }

    const SECOND_MAP: ButtonInputMap = ButtonInputMap::new(&[
        (HostControl::Left, ButtonTarget::new(1, "left")),
        (HostControl::South, ButtonTarget::new(1, "fire")),
    ]);
    const FIRST: PlayerInputMap<'static> = PlayerInputMap::digital(&TEST_MAP);
    const SECOND: PlayerInputMap<'static> = PlayerInputMap::digital(&SECOND_MAP);

    fn button(port: u8, name: &'static str, pressed: bool) -> InputEvent {
        InputEvent::Button {
            port,
            name: name.into(),
            pressed,
        }
    }

    fn sent(
        pads: &mut Pads,
        players: &[PlayerInputMap<'_>],
        pad: usize,
        change: PadChange,
    ) -> Vec<InputEvent> {
        let mut output = Vec::new();
        pads.change(pad, change, players, &mut output);
        output
    }

    #[test]
    fn gamepads_are_players_in_the_order_they_are_used() {
        let (mut pads, players) = (Pads::default(), [FIRST, SECOND]);
        let fire = |pressed| PadChange::Button(Button::South, pressed);
        // Numbers say nothing about order. The machine's main port here is 2.
        for (pad, port) in [(7, 2), (3, 1)] {
            let output = sent(&mut pads, &players, pad, fire(true));
            assert_eq!(output, [button(port, "fire", true)]);
        }
        // A third joins the first.
        let output = sent(&mut pads, &players, 5, fire(true));
        assert_eq!(output, [button(2, "fire", true)]);
        for (pad, port) in [(3, 1), (7, 2)] {
            let output = sent(&mut pads, &players, pad, fire(false));
            assert_eq!(output, [button(port, "fire", false)]);
        }
    }

    #[test]
    fn a_four_player_adapter_gives_four_gamepads_a_port_each() {
        const FIRE: [ButtonInputMap; 4] = [
            ButtonInputMap::new(&[(HostControl::South, ButtonTarget::new(1, "a"))]),
            ButtonInputMap::new(&[(HostControl::South, ButtonTarget::new(2, "a"))]),
            ButtonInputMap::new(&[(HostControl::South, ButtonTarget::new(3, "a"))]),
            ButtonInputMap::new(&[(HostControl::South, ButtonTarget::new(4, "a"))]),
        ];
        let players = FIRE.each_ref().map(PlayerInputMap::digital);
        let mut pads = Pads::default();
        let press = PadChange::Button(Button::South, true);
        // Then a fifth, with nowhere of its own to go.
        for (pad, port) in [(4, 1), (0, 2), (2, 3), (1, 4), (3, 1)] {
            let output = sent(&mut pads, &players, pad, press);
            assert_eq!(output, [button(port, "a", true)]);
        }
        // Player 3 unplugs. The others keep their ports.
        let output = sent(&mut pads, &players, 2, PadChange::Unplugged);
        assert_eq!(output, [button(3, "a", false)]);
        let output = sent(&mut pads, &players, 1, press);
        assert_eq!(output, [button(4, "a", true)]);
    }

    #[test]
    fn a_drifting_stick_does_not_take_the_first_place() {
        let (mut pads, players) = (Pads::default(), [FIRST, SECOND]);
        let stick = |value| PadChange::Axis(Axis::LeftStickX, value);
        assert_eq!(sent(&mut pads, &players, 0, stick(0.1)), []);
        let output = sent(&mut pads, &players, 1, stick(-1.0));
        assert_eq!(output, [button(2, "left", true)]);
        let output = sent(&mut pads, &players, 0, stick(-1.0));
        assert_eq!(output, [button(1, "left", true)]);
        // Holding it over sends nothing more, and letting go releases it.
        assert_eq!(sent(&mut pads, &players, 0, stick(-0.9)), []);
        let output = sent(&mut pads, &players, 0, stick(0.0));
        assert_eq!(output, [button(1, "left", false)]);
    }

    #[test]
    fn unplugging_releases_what_was_held_and_frees_the_place() {
        const AXES: AxisInputMap =
            AxisInputMap::new(&[(HostAxis::LeftStickX, AxisTarget::new(2, "x"))]);
        let first = PlayerInputMap {
            axes: &AXES,
            ..FIRST
        };
        let (mut pads, players) = (Pads::default(), [first, SECOND]);
        let fire = PadChange::Button(Button::South, true);
        sent(&mut pads, &players, 0, fire);
        sent(
            &mut pads,
            &players,
            0,
            PadChange::Axis(Axis::LeftStickX, 1.0),
        );
        sent(&mut pads, &players, 1, fire);

        let output = sent(&mut pads, &players, 0, PadChange::Unplugged);
        assert_eq!(output.len(), 2, "{output:?}");
        assert!(output.contains(&button(2, "fire", false)));
        assert!(output.contains(&InputEvent::Axis {
            port: 2,
            name: "x".into(),
            value: 0,
        }));
        assert_eq!(sent(&mut pads, &players, 0, PadChange::Unplugged), []);

        // The other keeps its place, and the next one used takes the empty one.
        let output = sent(&mut pads, &players, 1, fire);
        assert_eq!(output, [button(1, "fire", true)]);
        let output = sent(&mut pads, &players, 9, fire);
        assert_eq!(output, [button(2, "fire", true)]);
    }

    #[test]
    fn every_gamepad_is_the_only_player() {
        const AXES: AxisInputMap =
            AxisInputMap::new(&[(HostAxis::LeftStickX, AxisTarget::new(1, "x"))]);
        let only = PlayerInputMap {
            axes: &AXES,
            ..FIRST
        };
        let mut pads = Pads::default();
        for pad in 0..3 {
            // Small movements count straight away, as an analogue axis.
            let output = sent(
                &mut pads,
                &[only],
                pad,
                PadChange::Axis(Axis::LeftStickX, 0.25),
            );
            assert_eq!(
                output,
                [InputEvent::Axis {
                    port: 1,
                    name: "x".into(),
                    value: 8_191,
                }]
            );
            let output = sent(
                &mut pads,
                &[only],
                pad,
                PadChange::Button(Button::East, true),
            );
            assert_eq!(output, [button(2, "east", true)]);
        }
    }

    #[test]
    fn map_gamepad_axis_returns_none_for_unmapped_axes() {
        // Wildcard arm — right stick, triggers, and DPad axes are unmapped
        // because directional input flows through the dedicated DPad buttons.
        assert_eq!(map_gamepad_axis(Axis::RightStickX), None);
        assert_eq!(map_gamepad_axis(Axis::RightStickY), None);
        assert_eq!(map_gamepad_axis(Axis::LeftZ), None);
        assert_eq!(map_gamepad_axis(Axis::RightZ), None);
        assert_eq!(map_gamepad_axis(Axis::DPadX), None);
        assert_eq!(map_gamepad_axis(Axis::DPadY), None);
        assert_eq!(map_gamepad_axis(Axis::Unknown), None);
    }

    #[test]
    fn map_gamepad_analogue_axis_returns_none_for_unmapped_axes() {
        assert_eq!(map_gamepad_analogue_axis(Axis::RightStickX), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::RightStickY), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::LeftZ), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::RightZ), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::DPadX), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::DPadY), None);
        assert_eq!(map_gamepad_analogue_axis(Axis::Unknown), None);
    }

    #[test]
    fn normalize_axis_value_clamps_and_scales() {
        assert_eq!(normalize_axis_value(-2.0), i16::MIN);
        assert_eq!(normalize_axis_value(-1.0), i16::MIN);
        assert_eq!(normalize_axis_value(0.0), 0);
        assert_eq!(normalize_axis_value(1.0), i16::MAX);
        assert_eq!(normalize_axis_value(2.0), i16::MAX);
    }
}
