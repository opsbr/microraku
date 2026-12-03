//! A VM over the board's static GC region, and the RAM images it runs.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

use vm_core::{LoadError, PauseClock, Vm, VmConfig};

/// Root-stack capacity, as on the host (`port-host`) and tier 1, so a
/// program that fits there fits here.
pub const ROOT_CAPACITY: usize = 4096;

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

/// A VM plus the RAM images it has loaded. Images live as long as the VM
/// (ADR 0007): they are freed only after the VM is dropped.
pub struct Session {
    vm: ManuallyDrop<Vm>,
    images: Vec<Box<[u8]>>,
    image_bytes: usize,
}

impl Session {
    /// A fresh VM with every builtin installed, over the region.
    pub fn open(region: &mut GcRegion, pause: Option<PauseClock>) -> Result<Session, &'static str> {
        let heap = region.take().ok_or("the GC heap is still in use")?;
        let vm = Vm::try_with_heap(
            heap,
            VmConfig {
                heap_bytes: region.len(),
                gc_stress: false,
                root_capacity: ROOT_CAPACITY,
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
        builtins::install(&mut vm);
        Ok(Session {
            vm: ManuallyDrop::new(vm),
            images: Vec::new(),
            image_bytes: 0,
        })
    }

    /// Closes the session and gives the region back.
    pub fn close(mut self, region: &mut GcRegion) {
        // SAFETY: dropped exactly once; `self` is forgotten below so `Drop`
        // does not run.
        unsafe { ManuallyDrop::drop(&mut self.vm) };
        let images = core::mem::take(&mut self.images);
        core::mem::forget(self);
        drop(images);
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
        // A session dropped without `close` (a panic unwinding on the
        // host): free the VM before its images. The region stays marked as
        // taken, so it is never handed out twice.
        // SAFETY: dropped exactly once, here.
        unsafe { ManuallyDrop::drop(&mut self.vm) };
    }
}
