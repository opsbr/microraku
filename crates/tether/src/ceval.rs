//! Compile-time code of tethered compiles (ADR 0016 D8): `microraku
//! --board`, `--install` and the tethered REPL evaluate `constant`
//! initialisers and used `BEGIN` values on the computer, so an installed
//! program's tables arrive as image data and the board never runs the code
//! that made them.
//!
//! [`CompileVm`] is a VM of this host's build with the same prelude images
//! the board has, `hal-fake` with MMIO and every device refused, and the
//! board's name and chip from `HELLO`. Its globals are the prelude's, not
//! the REPL session's: it never ran the session's earlier lines, so code
//! that names one runs on the board ([`compiler::Evaluator::env`]).
//! Anything it cannot load or link is [`EvalError::Unavailable`] (the
//! constant runs on the board), never a compile error.
//!
//! The host does not evaluate when its answer could differ from the
//! board's: when the board's prelude is not this host's (`HELLO`'s CRC) or
//! its Nums are 32-bit (no M7 board is). Then every constant runs on the
//! board, as before M7, with the reason in `--disasm`.
//!
//! [`const_of`] (the value of what compile-time code returned) is shared
//! with the host's own evaluator (`port-host`).

use bytecode::image::ImageBuilder;
use compiler::{ConstVal, Env, EvalError, Evaluator, Globals};
use hal::{Events, Wake};
use hal_fake::{FakeConfig, FakeHal};
use vm_core::constw::{ConstError, Mirror};
use vm_core::{BoardIdentity, Status, Value, Vm, VmConfig};

/// Instructions per run slice (output is collected between slices).
const SLICE: u32 = 200_000;

/// The compile-time VM's GC heap: compile-time code may build a table
/// larger than a board's whole RAM (the image limits apply later).
const HEAP_BYTES: usize = 1024 * 1024;

/// Output of compile-time code (`note` in an initialiser), in the order it
/// was written: it appears on the computer, before the program runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Printed {
    /// Standard output.
    Out(Vec<u8>),
    /// Standard error.
    Err(Vec<u8>),
}

/// What a tethered compile evaluates for: the board of `HELLO`.
#[derive(Clone, Debug, Default)]
pub struct Target {
    /// `Board::name()` (`HELLO`'s board).
    pub board: String,
    /// `Board::chip()` (`HELLO`'s chip; empty: unknown).
    pub chip: String,
    /// The board's prelude is not this host's: no evaluation.
    pub prelude_differs: bool,
    /// The board's Nums are 32-bit (a `num32` firmware; none exists in
    /// M7, and `HELLO` has no field for it yet): no evaluation, as the
    /// computer's f64 results would differ.
    pub num32: bool,
}

/// The compile-time VM of a tethered front end, built on first use.
pub struct CompileVm {
    /// The prelude images the board has.
    images: Vec<Vec<u8>>,
    /// The same, leaked when a VM first starts (the VM reads images in
    /// place); every later VM of this front end reuses them.
    prelude: Vec<&'static [u8]>,
    running: Option<Running>,
    identity: &'static BoardIdentity,
    /// Why nothing is evaluated (the opt-outs, or a VM that failed to
    /// start); `None`: evaluate.
    unavailable: Option<String>,
    /// What the evaluations printed since [`take_printed`](Self::take_printed).
    printed: Vec<Printed>,
    /// Why constants run on the board (`--disasm`).
    notes: Vec<String>,
    /// Why the last evaluation's value could not be stored.
    unstorable: Option<String>,
}

/// A started compile VM. Field order matters: `vm` drops before `images`,
/// the evaluation images it reads in place.
struct Running {
    vm: Vm,
    hal: FakeHal,
    /// The evaluation images loaded into `vm`, owned here so that
    /// [`CompileVm::reset`] (a new REPL session) frees them with the VM
    /// instead of leaking one per evaluation for the life of the process.
    images: Vec<Box<[u8]>>,
}

impl CompileVm {
    /// A compile-time VM for `prelude` (the images the board has), for an
    /// unknown board until [`set_target`](Self::set_target).
    pub fn new(prelude: &[Vec<u8>]) -> CompileVm {
        CompileVm {
            images: prelude.to_vec(),
            prelude: Vec::new(),
            running: None,
            identity: &BoardIdentity::UNKNOWN,
            unavailable: None,
            printed: Vec::new(),
            notes: Vec::new(),
            unstorable: None,
        }
    }

    /// Evaluates for `t` from now on.
    pub fn set_target(&mut self, t: &Target) {
        if self.identity.name != t.board || self.identity.chip != t.chip {
            // Once per connection: a few bytes.
            self.identity = Box::leak(Box::new(BoardIdentity {
                name: Box::leak(t.board.clone().into_boxed_str()),
                chip: Box::leak(t.chip.clone().into_boxed_str()),
                pin: no_named_pins,
            }));
        }
        self.unavailable = if t.prelude_differs {
            Some(String::from("the board's prelude is not this host's"))
        } else if t.num32 {
            Some(String::from("the board's Nums are 32-bit"))
        } else {
            None
        };
    }

    /// Forgets what earlier evaluations did (a new REPL session): the next
    /// one starts a fresh VM.
    pub fn reset(&mut self) {
        self.running = None;
        self.printed.clear();
        self.notes.clear();
    }

    /// What compile-time code printed since the last call.
    pub fn take_printed(&mut self) -> Vec<Printed> {
        core::mem::take(&mut self.printed)
    }

    /// Adds a message after what compile-time code printed.
    pub fn push_printed(&mut self, p: Printed) {
        self.printed.push(p);
    }

    /// Why constants of the compiles since the last call run on the board.
    pub fn take_notes(&mut self) -> Vec<String> {
        core::mem::take(&mut self.notes)
    }

    /// A VM of this build with the prelude.
    fn start(&mut self) -> Result<Running, String> {
        if self.prelude.is_empty() {
            self.prelude = core::mem::take(&mut self.images)
                .into_iter()
                .map(|p| &*Box::leak(p.into_boxed_slice()))
                .collect();
        }
        let mut vm = Vm::try_new(VmConfig {
            heap_bytes: HEAP_BYTES,
            gc_stress: false,
            root_capacity: 4096,
            builtin_names: Some(builtins::NAMES),
        })
        .map_err(|e| String::from(e.message()))?;
        builtins::install(&mut vm);
        let mut r = Running {
            vm,
            hal: FakeHal::with_config(FakeConfig {
                trace: false,
                ..FakeConfig::default()
            }),
            images: Vec::new(),
        };
        r.hal.set_mmio_enabled(false);
        for &img in &self.prelude {
            let idx = r.vm.load_image(img).map_err(|e| e.render())?;
            r.vm.start_main(idx)?;
            if let Err(e) = r.run(&mut self.printed) {
                return Err(format!("the prelude failed to initialise: {e}"));
            }
        }
        Ok(r)
    }

    fn eval_inner(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError> {
        if let Some(why) = &self.unavailable {
            return Err(EvalError::Unavailable(why.clone()));
        }
        let identity = self.identity;
        if self.running.is_none() {
            match self.start() {
                Ok(r) => self.running = Some(r),
                Err(e) => {
                    let why = format!("the computer's VM did not start: {e}");
                    self.unavailable = Some(why.clone());
                    return Err(EvalError::Unavailable(why));
                }
            }
        }
        let Some(r) = self.running.as_mut() else {
            return Err(EvalError::Unavailable(String::from("no VM")));
        };
        let owned = image.into_boxed_slice();
        // SAFETY: the bytes are on the heap and do not move when the box
        // does; `r.images` keeps them until `r` is dropped, after `r.vm`
        // (field order), the only reader of the reference.
        let bytes: &'static [u8] = unsafe { &*(&*owned as *const [u8]) };
        r.images.push(owned);
        // A name or a global the computer's VM does not have: the code
        // runs on the board.
        let idx =
            r.vm.load_image(bytes)
                .map_err(|e| EvalError::Unavailable(e.render()))?;
        r.vm.start_main(idx).map_err(EvalError::Unavailable)?;
        r.vm.compile_time = true;
        r.vm.board = identity;
        let printed = &mut self.printed;
        let v = r.run(printed);
        r.vm.compile_time = false;
        let v = v.map_err(EvalError::Died)?;
        match const_of(
            &r.vm,
            v,
            out,
            Mirror {
                image: idx,
                map: mirror,
            },
        ) {
            Ok(Ok(c)) => Ok(c),
            Ok(Err(why)) => {
                self.unstorable = Some(why);
                Ok(ConstVal::Runtime)
            }
            Err(m) => Err(EvalError::Died(m)),
        }
    }
}

impl Running {
    /// Runs the started code to its end: its value, or the message of the
    /// exception that ended it.
    fn run(&mut self, printed: &mut Vec<Printed>) -> Result<Value, String> {
        loop {
            let st = self.vm.run(&mut self.hal, SLICE);
            self.drain(printed);
            match st {
                Status::Yielded => continue,
                Status::NeedsEvent => {
                    // The fake HAL's clock is virtual: `sleep` never waits.
                    if matches!(
                        self.hal.wait_for_event(self.vm.next_deadline()),
                        Wake::Exhausted
                    ) {
                        self.vm.reset();
                        return Err(String::from("deadlock in compile-time code"));
                    }
                }
                Status::Done(v) => return Ok(v),
                Status::Error(e) => {
                    let m = self.vm.builtin_message(e);
                    self.vm.reset();
                    return Err(m);
                }
            }
        }
    }

    fn drain(&mut self, printed: &mut Vec<Printed>) {
        let out = self.hal.take_console_output();
        if !out.is_empty() {
            printed.push(Printed::Out(out));
        }
        let err = self.vm.take_stderr();
        if !err.is_empty() {
            printed.push(Printed::Err(err));
        }
    }
}

fn no_named_pins(_: &str) -> Option<hal::PinId> {
    None
}

/// The [`Evaluator`] of one tethered compile: the front end's
/// [`CompileVm`] and the prelude's globals it has.
pub(crate) struct Tethered<'f> {
    pub(crate) vm: &'f mut CompileVm,
    pub(crate) env: &'f Env,
}

impl Evaluator for Tethered<'_> {
    fn eval(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError> {
        self.vm.unstorable = None;
        self.vm.eval_inner(image, out, mirror)
    }

    fn unstorable(&mut self) -> Option<String> {
        self.vm.unstorable.take()
    }

    fn note(&mut self, note: &str) {
        self.vm.notes.push(String::from(note));
    }

    fn env(&self) -> Option<&dyn Globals> {
        Some(self.env)
    }

    fn detached(&self) -> bool {
        true
    }
}

/// The compile-time value of what compile-time code returned: a scalar or
/// a container written into `out` ([`Vm::write_const`]); `Ok(Err(why))`
/// when it cannot be stored (it is evaluated again at run time).
pub fn const_of(
    vm: &Vm,
    v: Value,
    out: &mut ImageBuilder,
    mirror: Mirror<'_>,
) -> Result<Result<ConstVal, String>, String> {
    if let Some(i) = vm.int_of(v) {
        return Ok(Ok(ConstVal::Int(i)));
    }
    if let Some(f) = vm.num_of(v) {
        return Ok(Ok(ConstVal::Num(f)));
    }
    if vm.is_str(v) {
        return Ok(Ok(ConstVal::Str(String::from(vm.str_of(v)))));
    }
    match v {
        Value::TRUE => return Ok(Ok(ConstVal::Bool(true))),
        Value::FALSE => return Ok(Ok(ConstVal::Bool(false))),
        Value::NIL => return Ok(Ok(ConstVal::Nil)),
        _ => {}
    }
    match vm.write_const(v, out, Some(mirror), usize::MAX) {
        Ok(w) => Ok(Ok(ConstVal::Word {
            word: w.word,
            mutable: w.mutable,
            builder: out.id(),
        })),
        // Objects, Ranges, lazy lists ...: evaluated again at run time.
        Err(ConstError::Unstorable(x)) => Ok(Err(unstorable_why(vm, x))),
        Err(ConstError::TooDeep) => Err(String::from("constant nested too deeply")),
        Err(ConstError::TooLarge(n)) => Err(format!("constant too large ({n} bytes)")),
        Err(ConstError::Build(e)) => Err(String::from(e.as_str())),
    }
}

/// `value is a Point (unstorable)`, for `--disasm` (ADR 0016 D6).
fn unstorable_why(vm: &Vm, x: Value) -> String {
    if x.is_empty() {
        return String::from("value has a hole outside an Array (unstorable)");
    }
    if x.is_itemized() {
        return String::from("value is an item, `$(...)` (unstorable)");
    }
    let class = vm.class_name(vm.class_of(x));
    compiler::unstorable_reason(class, vm.is_lazy_list(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The opt-outs (ADR 0016 D8): nothing is evaluated, before any VM
    /// starts, and the reason reaches `--disasm`.
    #[test]
    fn opt_outs_make_every_evaluation_unavailable() {
        let env = Env::new();
        for (t, why) in [
            (
                Target {
                    num32: true,
                    ..Target::default()
                },
                "the board's Nums are 32-bit",
            ),
            (
                Target {
                    prelude_differs: true,
                    ..Target::default()
                },
                "the board's prelude is not this host's",
            ),
        ] {
            let mut vm = CompileVm::new(&[]);
            vm.set_target(&t);
            let mut ev = Tethered {
                vm: &mut vm,
                env: &env,
            };
            let mut out = ImageBuilder::new();
            match ev.eval(Vec::new(), &mut out, &[]) {
                Err(EvalError::Unavailable(m)) => assert_eq!(m, why),
                _ => panic!("evaluated for {t:?}"),
            }
            assert!(vm.running.is_none());
        }
    }
}
