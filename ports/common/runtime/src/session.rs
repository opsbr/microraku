//! A VM over the board's static GC region, and the RAM images it runs.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

#[cfg(feature = "standalone-repl")]
use parser::ParseContext;

use vm_core::{BoardIdentity, LoadError, PauseClock, Vm, VmConfig};

/// Root-stack capacity (ADR 0014, D3): 1 KiB of Rust heap instead of the
/// host's 4,096 roots (16 KiB). The most ever in use was 7, over 70
/// programs and 622 REPL inputs; the recursions over data root nothing per
/// level, and a full stack throws instead of panicking (`Vm::root`;
/// `t/spec/deep-data.raku`, `crates/port-host/tests/roots.rs`).
pub const ROOT_CAPACITY: usize = 256;

/// Standard error the VM holds for the runtime between two slices
/// ([`Vm::stderr_max`]); more is cut with a note.
pub const STDERR_MAX: usize = 4096;

/// The static GC region, handed to one VM at a time.
pub struct GcRegion {
    ptr: *mut u8,
    len: usize,
    taken: bool,
}

// SAFETY: the region is exclusively owned by this value (it was given as
// `&'static mut`); moving it to another thread moves that ownership.
unsafe impl Send for GcRegion {}

impl GcRegion {
    /// Takes ownership of `buf` for the board's life.
    pub fn new(buf: &'static mut [u8]) -> GcRegion {
        GcRegion {
            ptr: buf.as_mut_ptr(),
            len: buf.len(),
            taken: false,
        }
    }

    /// Size in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True for an empty region.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// A zeroed heap over the region, or `None` while a session holds it.
    fn take(&mut self) -> Option<gc::Heap> {
        if self.taken {
            return None;
        }
        self.taken = true;
        // SAFETY: `taken` was false, so no heap (and no session) refers to
        // the region: the last one was dropped before `release`. The region
        // is `len` writable bytes owned by us (`new`); zeroing makes every
        // byte initialised, and the slice is `'static` because the original
        // borrow was.
        let region: &'static mut [u8] = unsafe {
            self.ptr.write_bytes(0, self.len);
            core::slice::from_raw_parts_mut(self.ptr, self.len)
        };
        Some(gc::Heap::from_static(region))
    }

    /// Gives the region back (the heap from [`take`](Self::take) has been
    /// dropped).
    fn release(&mut self) {
        self.taken = false;
    }

    /// Returns the region (no session may be open).
    pub fn into_inner(self) -> &'static mut [u8] {
        assert!(!self.taken, "GC region still in use");
        // SAFETY: as in `take`: nothing else refers to the region.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

/// The standalone REPL's state of one session: it ends with the VM.
#[derive(Default)]
pub struct ReplState {
    /// Operators and terms earlier lines declared.
    #[cfg(feature = "standalone-repl")]
    pub ctx: ParseContext,
    /// Modules `use`d by earlier lines (later lines start with them).
    pub uses: Vec<String>,
    /// Inputs compiled so far (`<repl-N>`).
    pub lines: u32,
    /// Globals that only compile-time code defined (`BEGIN { my $t }`):
    /// the compile environment does not see them, as on the host, whose
    /// environment never learns the evaluator's definitions.
    pub hidden: Vec<String>,
    /// Globals earlier lines declared as constants (ADR 0016 D9): later
    /// lines read them (the board keeps no values) and never itemize a
    /// `$` one.
    #[cfg(feature = "standalone-repl")]
    pub constants: Vec<String>,
    /// Global slots after the builtins and the prelude: a global in a
    /// later slot was defined by a REPL line (or the program the REPL
    /// continues in), and a REPL line redeclaring it reuses the slot.
    pub base_slots: usize,
}

impl ReplState {
    /// Whether an earlier line declared `name` as a term (a sigilless
    /// variable or a constant): then a bare command word is Raku.
    pub fn is_term(&self, name: &str) -> bool {
        #[cfg(feature = "standalone-repl")]
        return self.ctx.is_term(name);
        #[cfg(not(feature = "standalone-repl"))]
        {
            let _ = name;
            false
        }
    }
}

/// A VM plus the RAM images it has loaded. Images live as long as the VM
/// (ADR 0007): they are freed only after the VM is dropped.
pub struct Session {
    vm: ManuallyDrop<Vm>,
    images: Vec<Box<[u8]>>,
    image_bytes: usize,
    /// The standalone REPL's state.
    pub repl: ReplState,
}

impl Session {
    /// A fresh VM with every builtin installed, over the region, on
    /// `board` (`Board::name()`, named pins, the `?mmio` chip).
    pub fn open(
        region: &mut GcRegion,
        pause: Option<PauseClock>,
        board: &'static BoardIdentity,
    ) -> Result<Session, &'static str> {
        let heap = region.take().ok_or("the GC heap is still in use")?;
        let vm = Vm::try_with_heap(
            heap,
            VmConfig {
                heap_bytes: region.len(),
                gc_stress: false,
                root_capacity: ROOT_CAPACITY,
                builtin_names: Some(builtins::NAMES),
            },
        );
        let mut vm = match vm {
            Ok(vm) => vm,
            Err(_) => {
                // The heap went down with the error.
                region.release();
                return Err("the GC heap is too small to start the VM");
            }
        };
        vm.pause_clock = pause;
        vm.board = board;
        // The runtime takes standard error after every slice; one `note`
        // of a large string must not fill the Rust heap meanwhile.
        vm.stderr_max = STDERR_MAX;
        // The VM's own recursions stop above the board's stack floor.
        vm.stack_check = Some(crate::stackfloor::vm_stack_low);
        builtins::install(&mut vm);
        Ok(Session {
            vm: ManuallyDrop::new(vm),
            images: Vec::new(),
            image_bytes: 0,
            repl: ReplState::default(),
        })
    }

    /// Closes the session and gives the region back.
    pub fn close(self, region: &mut GcRegion) {
        // `Drop` frees the VM; then the fields drop: its images and the
        // REPL's state. (`mem::forget` here used to leak that state: ~33
        // bytes of Rust heap per REPL session with a class, found on a
        // Pico 2 by `:new` cycles.)
        drop(self);
        region.release();
    }

    /// The VM.
    pub fn vm(&mut self) -> &mut Vm {
        &mut self.vm
    }

    /// The VM (shared).
    pub fn vm_ref(&self) -> &Vm {
        &self.vm
    }

    /// Loads (verifies and links) an image that lives in flash.
    pub fn load_static(&mut self, bytes: &'static [u8]) -> Result<usize, LoadError> {
        self.vm.load_image(bytes)
    }

    /// Loads an image received into RAM; the session keeps it.
    pub fn load_owned(&mut self, image: Box<[u8]>) -> Result<usize, LoadError> {
        // SAFETY: the box's heap allocation does not move when the box is
        // pushed into `images`, and `images` is freed only after the VM
        // (see `close` and `Drop`), so the VM never sees a dangling slice.
        let bytes: &'static [u8] =
            unsafe { core::slice::from_raw_parts(image.as_ptr(), image.len()) };
        let n = image.len();
        if self.images.try_reserve(1).is_err() {
            return Err(LoadError::Limit(bytecode::verify::NO_MEMORY));
        }
        let r = self.vm.load_image(bytes);
        // A failed load leaves no reference in the VM (`load_image` rolls
        // back), so the image is freed right away.
        if r.is_ok() {
            self.image_bytes += n;
            self.images.push(image);
        }
        r
    }

    /// RAM images loaded and their total size.
    pub fn ram_images(&self) -> (usize, usize) {
        (self.images.len(), self.image_bytes)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Free the VM before its images (the fields drop after this). A
        // session dropped without `close` (a panic unwinding on the host)
        // leaves the region marked as taken, so it is never handed out
        // twice.
        // SAFETY: dropped exactly once, here (`vm` is never used after).
        unsafe { ManuallyDrop::drop(&mut self.vm) };
    }
}
