//! The panic hook (ADR 0017 D2): the panic's message and place go to the
//! page on fd 2 before the abort, for the crash notice. A test of its own
//! (its own process): a panic hook is process-wide.

use microraku_wasm::{js, panic_hook};

#[test]
fn the_hook_writes_the_message_on_fd_2() {
    std::panic::set_hook(Box::new(panic_hook));
    let r = std::panic::catch_unwind(|| panic!("the board fell over: {}", 42));
    let _ = std::panic::take_hook();
    assert!(r.is_err());
    let text = String::from_utf8(js::take_written(2)).expect("UTF-8");
    assert!(text.contains("panicked at"), "{text:?}");
    assert!(text.contains("tests/panic.rs"), "{text:?}");
    assert!(text.ends_with("the board fell over: 42\n"), "{text:?}");
    assert!(js::take_written(1).is_empty(), "nothing on the console");
}
