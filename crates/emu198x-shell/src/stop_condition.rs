//! Conditions on the steps that run to an address.
//!
//! A condition is read from [`DebugTarget::cpu_state`] and memory, only when
//! the program counter arrives, so any machine with a debug target supports it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::debug::DebugTarget;

/// What must hold for an arrival at the address to count.
///
/// In JSON, one of:
///
/// ```json
/// {"flag": "carry", "is": false}
/// {"reg": "a", "eq": 0}
/// {"addr": 49152, "eq": 255}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "a condition is {flag, is}, {reg, eq} or {addr, eq}"
)]
pub enum StopCondition {
    /// A CPU flag is set or clear.
    Flag(FlagCondition),
    /// A register holds a value.
    Register(RegisterCondition),
    /// A byte of memory, as the CPU sees it, holds a value.
    Memory(MemoryCondition),
}

/// A CPU flag and the state it must be in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlagCondition {
    /// Which flag.
    pub flag: StopFlag,
    /// `true` for set, `false` for clear.
    pub is: bool,
}

/// A register and the value it must hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterCondition {
    /// The register's name in `query_cpu`. Half of a Z80 or SM83 pair works
    /// too, so `a` is the top byte of `af`.
    pub reg: String,
    /// The value.
    pub eq: u32,
}

/// An address and the byte it must hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryCondition {
    /// The address, read without side effects.
    pub addr: u32,
    /// The byte.
    pub eq: u8,
}

/// The flags every supported CPU has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopFlag {
    /// Carry. On a 6502 it is clear after a borrow, as the CPU leaves it.
    Carry,
    /// Zero.
    Zero,
}

impl StopCondition {
    /// Whether the condition holds now, or why this CPU can't answer.
    pub(crate) fn holds(&self, target: &dyn DebugTarget) -> Result<bool, String> {
        match self {
            Self::Memory(memory) => Ok(target.peek(memory.addr) == memory.eq),
            Self::Register(register) => {
                let state = target.cpu_state();
                register_value(&state, &register.reg.to_ascii_lowercase())
                    .map(|value| value == register.eq)
                    .ok_or_else(|| {
                        format!(
                            "this CPU has no register `{}` to compare; it reports {}",
                            register.reg,
                            names(&state)
                        )
                    })
            }
            Self::Flag(flag) => {
                let state = target.cpu_state();
                flag_value(&state, flag.flag)
                    .map(|set| set == flag.is)
                    .ok_or_else(|| {
                        format!(
                            "this CPU's flags aren't known; it reports {}",
                            names(&state)
                        )
                    })
            }
        }
    }
}

fn names(state: &Value) -> String {
    state.as_object().map_or_else(String::new, |fields| {
        fields.keys().cloned().collect::<Vec<_>>().join(", ")
    })
}

/// A field as a number: `"$1F"`, or a plain JSON integer.
fn number(state: &Value, name: &str) -> Option<u32> {
    match state.get(name)? {
        Value::String(text) => u32::from_str_radix(text.strip_prefix('$')?, 16).ok(),
        value => value.as_u64().and_then(|value| u32::try_from(value).ok()),
    }
}

fn register_value(state: &Value, name: &str) -> Option<u32> {
    if let Some(value) = number(state, name) {
        return Some(value);
    }
    let (pair, high) = match name {
        "a" => ("af", true),
        "f" => ("af", false),
        "b" => ("bc", true),
        "c" => ("bc", false),
        "d" => ("de", true),
        "e" => ("de", false),
        "h" => ("hl", true),
        "l" => ("hl", false),
        _ => return None,
    };
    let value = number(state, pair)?;
    Some(if high { value >> 8 } else { value & 0xFF })
}

/// Each CPU family reports its flags under its own register name, which is
/// what tells them apart here.
fn flag_value(state: &Value, flag: StopFlag) -> Option<bool> {
    // The SM83 also has an `af`, laid out differently, but names its flags.
    if let Some(flags) = state.get("flags").and_then(Value::as_object) {
        let name = match flag {
            StopFlag::Carry => "c",
            StopFlag::Zero => "z",
        };
        return flags.get(name)?.as_bool();
    }
    // (register, carry bit, zero bit)
    let (register, carry, zero) = [
        ("af", 0, 6), // Z80
        ("p", 0, 1),  // 6502 and 65816
        ("cc", 0, 2), // 6809
        ("sr", 0, 2), // 68000
    ]
    .into_iter()
    .find(|(register, ..)| state.get(register).is_some())?;
    let bit = match flag {
        StopFlag::Carry => carry,
        StopFlag::Zero => zero,
    };
    Some(number(state, register)? >> bit & 1 != 0)
}

/// How a run to an address ended.
pub(crate) struct Arrival {
    pub reached: bool,
    pub arrivals: u64,
    pub ticks: u64,
    pub steps: u64,
}

/// Step whole instructions until the program counter arrives at one of
/// `targets` with `when` holding, for the `skip + 1`th time, or `budget`
/// instructions pass. Starting on a target counts as arriving.
pub(crate) fn run_to(
    target: &mut dyn DebugTarget,
    targets: &[u32],
    when: Option<&StopCondition>,
    skip: u64,
    budget: u64,
    mut step: impl FnMut(&mut dyn DebugTarget) -> (u64, bool),
) -> Result<Arrival, String> {
    // A name this CPU doesn't have is a mistake in the step. Say so now, not
    // after a run that could never have stopped.
    if let Some(when) = when {
        when.holds(target)?;
    }
    let mut run = Arrival {
        reached: false,
        arrivals: 0,
        ticks: 0,
        steps: 0,
    };
    let mut stalled = false;
    loop {
        if targets.contains(&target.pc())
            && when.map_or(Ok(true), |condition| condition.holds(target))?
        {
            run.arrivals += 1;
            if run.arrivals > skip {
                run.reached = true;
                return Ok(run);
            }
        }
        if stalled || run.steps >= budget {
            return Ok(run);
        }
        let (ticks, completed) = step(target);
        run.ticks += ticks;
        if completed {
            run.steps += 1;
        } else {
            stalled = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_cpu_reports_carry_and_zero_from_its_own_register() {
        // (state with carry only, state with zero only)
        for (cpu, carry, zero) in [
            ("Z80", json!({"af": "$0001"}), json!({"af": "$0040"})),
            ("6502", json!({"p": "$01"}), json!({"p": "$02"})),
            ("6809", json!({"cc": "$01"}), json!({"cc": "$04"})),
            ("68000", json!({"sr": "$2001"}), json!({"sr": "$2004"})),
            (
                "SM83",
                json!({"af": "$0010", "flags": {"z": false, "c": true}}),
                json!({"af": "$0080", "flags": {"z": true, "c": false}}),
            ),
        ] {
            let read = |state: &Value| {
                (
                    flag_value(state, StopFlag::Carry),
                    flag_value(state, StopFlag::Zero),
                )
            };
            assert_eq!(read(&carry), (Some(true), Some(false)), "{cpu} carry");
            assert_eq!(read(&zero), (Some(false), Some(true)), "{cpu} zero");
        }
        assert_eq!(flag_value(&json!({"st": "$C000"}), StopFlag::Carry), None);
    }

    #[test]
    fn a_register_is_read_whole_or_as_half_of_a_pair() {
        let z80 = json!({"af": "$12FF", "iy": "$5C3A"});
        assert_eq!(register_value(&z80, "a"), Some(0x12));
        assert_eq!(register_value(&z80, "f"), Some(0xFF));
        assert_eq!(register_value(&z80, "iy"), Some(0x5C3A));
        assert_eq!(register_value(&z80, "x"), None);
        // On a 6809, `a` is its own register and there is no pair to split.
        assert_eq!(register_value(&json!({"a": "$7F"}), "a"), Some(0x7F));
    }

    #[test]
    fn conditions_parse_from_the_documented_json() {
        for (text, expected) in [
            (
                r#"{"flag":"carry","is":false}"#,
                StopCondition::Flag(FlagCondition {
                    flag: StopFlag::Carry,
                    is: false,
                }),
            ),
            (
                r#"{"reg":"a","eq":0}"#,
                StopCondition::Register(RegisterCondition {
                    reg: "a".into(),
                    eq: 0,
                }),
            ),
            (
                r#"{"addr":49152,"eq":255}"#,
                StopCondition::Memory(MemoryCondition {
                    addr: 49152,
                    eq: 255,
                }),
            ),
        ] {
            assert_eq!(
                serde_json::from_str::<StopCondition>(text).expect(text),
                expected
            );
        }
        let error = serde_json::from_str::<StopCondition>(r#"{"reg":"a","ne":0}"#)
            .expect_err("`ne` isn't supported")
            .to_string();
        assert!(error.contains("{reg, eq}"), "{error}");
    }

    /// A loader's outer loop: it calls a routine for each block, then tests
    /// the result at $20. The routine leaves carry set for a good block and clear for a bad one. `IY` holds
    /// the block number, as in Speedlock 2.
    struct BlockLoader {
        good: &'static [bool],
        steps: u32,
    }

    impl BlockLoader {
        const ROUTINE: u32 = 0x10;
        const TEST: u32 = 0x20;

        fn new(good: &'static [bool]) -> Self {
            Self { good, steps: 0 }
        }

        fn block(&self) -> usize {
            (self.steps / 2) as usize
        }
    }

    impl crate::debug::DebugPrimitives for BlockLoader {
        fn dbg_pc(&self) -> u32 {
            if self.steps.is_multiple_of(2) {
                Self::ROUTINE
            } else {
                Self::TEST
            }
        }
        fn dbg_peek(&self, _addr: u32) -> u8 {
            self.block() as u8
        }
        fn dbg_poke(&mut self, _addr: u32, _value: u8) {}
        fn dbg_cpu_state(&self) -> Value {
            let good = self.good.get(self.block()).copied().unwrap_or(true);
            json!({
                "af": format!("${:04X}", u16::from(good)),
                "iy": format!("${:04X}", self.block()),
            })
        }
        fn dbg_disassemble(&self, _addr: u32) -> Option<(String, u8)> {
            None
        }
        fn dbg_step(&mut self) -> u64 {
            self.steps += 1;
            4
        }
    }

    fn run(
        machine: &mut BlockLoader,
        when: Option<&StopCondition>,
        skip: u64,
        budget: u64,
    ) -> Result<Arrival, String> {
        run_to(
            machine,
            &[BlockLoader::TEST],
            when,
            skip,
            budget,
            |target| (target.step_instruction(), true),
        )
    }

    fn carry_clear() -> StopCondition {
        StopCondition::Flag(FlagCondition {
            flag: StopFlag::Carry,
            is: false,
        })
    }

    #[test]
    fn a_flag_condition_stops_at_the_block_that_failed() {
        let mut machine = BlockLoader::new(&[true, true, true, false, true, false]);
        let stop = run(&mut machine, Some(&carry_clear()), 0, 100).expect("Z80 flags");
        assert!(stop.reached);
        assert_eq!(
            machine.block(),
            3,
            "the first bad block, not the first call"
        );
        assert_eq!((stop.arrivals, stop.steps, stop.ticks), (1, 7, 28));
    }

    #[test]
    fn skip_counts_arrivals_and_only_those_where_the_condition_holds() {
        let good = &[true, false, true, false, false];
        let mut machine = BlockLoader::new(good);
        assert!(
            run(&mut machine, None, 4, 100)
                .expect("no condition")
                .reached
        );
        assert_eq!(machine.block(), 4, "the fifth arrival");

        let mut machine = BlockLoader::new(good);
        let stop = run(&mut machine, Some(&carry_clear()), 1, 100).expect("Z80 flags");
        assert!(stop.reached);
        assert_eq!(machine.block(), 3, "the second bad block");
        assert_eq!(stop.arrivals, 2);
    }

    #[test]
    fn registers_and_memory_can_be_the_condition() {
        for when in [
            StopCondition::Register(RegisterCondition {
                reg: "IY".into(),
                eq: 2,
            }),
            StopCondition::Memory(MemoryCondition { addr: 0, eq: 2 }),
        ] {
            let mut machine = BlockLoader::new(&[]);
            assert!(
                run(&mut machine, Some(&when), 0, 100)
                    .expect("known")
                    .reached
            );
            assert_eq!(machine.block(), 2, "{when:?}");
        }
    }

    #[test]
    fn a_condition_that_never_holds_runs_out_the_budget() {
        let mut machine = BlockLoader::new(&[]);
        let stop = run(&mut machine, Some(&carry_clear()), 0, 50).expect("Z80 flags");
        assert!(!stop.reached);
        assert_eq!((stop.arrivals, stop.steps), (0, 50));
    }

    #[test]
    fn a_name_the_cpu_does_not_have_is_an_error_before_anything_runs() {
        let mut machine = BlockLoader::new(&[]);
        let when = StopCondition::Register(RegisterCondition {
            reg: "d0".into(),
            eq: 0,
        });
        let error = run(&mut machine, Some(&when), 0, 100)
            .err()
            .expect("a Z80 has no d0");
        assert!(
            error.contains("`d0`") && error.contains("af, iy"),
            "{error}"
        );
        assert_eq!(machine.steps, 0);
    }
}
