//! The esp-config keys `ports/esp/.cargo/config.toml` must set (ADR 0018
//! D9, and the RAM loop's jump tables), and the tier-0 test that reads
//! that file. The firmware's build.rs also fails when the environment it
//! runs in lacks one (a build started outside `ports/esp`, where cargo
//! does not read that config).
//!
//! esp-rtos's and esp-hal's own stack checks arm a 4-byte watchpoint on
//! `_stack_end_cpu0 + 60` (trigger 0 on RISC-V, DBREAK0 on Xtensa), which
//! after the carve ([`crate::boards::carve`]) lies inside the GC heap: the
//! first GC write there would raise a breakpoint exception. So they are
//! switched off in `[env]` with `force = true` (a developer's environment
//! cannot turn them back on); the names follow esp-config 0.8.0's prefix
//! rule (`<CRATE>_CONFIG_<OPTION>`, screaming snake case) and the options
//! of esp-hal 1.2.3's and esp-rtos 0.4.0's `esp_config.yml`.

/// Each key and the value it must have.
pub const ESP_CONFIG: [(&str, &str); 5] = [
    // The watchpoint inside the GC heap.
    ("ESP_RTOS_CONFIG_HW_TASK_OVERFLOW_DETECTION", "false"),
    // The same slot, armed at init.
    ("ESP_HAL_CONFIG_STACK_GUARD_MONITORING", "false"),
    // Already the default; stated so it stays: a canary in the GC heap.
    ("ESP_RTOS_CONFIG_SW_TASK_OVERFLOW_DETECTION", "false"),
    // Harmless (its range covers the whole carve); stated so a default
    // change shows here.
    ("ESP_RTOS_CONFIG_STACK_POINTER_RANGE_CHECK", "true"),
    // Not a stack check: esp-hal includes `rwdata_hook.x` (which the
    // firmware's build.rs writes into its OUT_DIR) in `.data`, so the
    // interpreter loop's jump tables go to RAM with it (ADR 0018 D3,
    // docs/design.md "Interpreter placement").
    ("ESP_HAL_CONFIG_USE_RWDATA_LD_HOOK", "true"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// One `[env]` entry of a cargo config: `KEY = { value = "v", force = true }`.
    fn env_entry<'a>(file: &'a str, key: &str) -> Option<&'a str> {
        let mut in_env = false;
        for line in file.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_env = line == "[env]";
                continue;
            }
            if !in_env {
                continue;
            }
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(v) = rest.trim_start().strip_prefix('=') {
                    return Some(v.trim());
                }
            }
        }
        None
    }

    fn file() -> &'static str {
        include_str!("../../.cargo/config.toml")
    }

    /// ADR 0018 D9: every key is set, forced, to its value.
    #[test]
    fn the_cargo_config_sets_the_esp_config_keys() {
        for (key, value) in ESP_CONFIG {
            let entry = env_entry(file(), key).unwrap_or_else(|| panic!("{key} is not in [env]"));
            let want = std::format!("{{ value = \"{value}\", force = true }}");
            assert_eq!(entry, want, "{key}");
        }
    }

    /// ADR 0018 D3: no rustflags (an environment `RUSTFLAGS` would replace
    /// them: link arguments come from `build.rs`), no `[build]` target, no
    /// `[unstable]` table; the S3 links with `rust-lld`.
    #[test]
    fn the_cargo_config_has_no_rustflags() {
        let f = file();
        for line in f.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
            assert!(!line.starts_with("rustflags"), "{line}");
            assert!(line != "[build]" && line != "[unstable]", "{line}");
            assert!(!line.starts_with("target ="), "{line}");
        }
        assert!(f.contains("[target.xtensa-esp32s3-none-elf]\nlinker = \"rust-lld\""));
    }

    #[test]
    fn the_parser() {
        let f = "[x]\nA = 1\n[env]\nA = { value = \"false\", force = true }\nAB = 2\n";
        assert_eq!(
            env_entry(f, "A"),
            Some("{ value = \"false\", force = true }")
        );
        assert_eq!(env_entry(f, "AB"), Some("2"));
        assert_eq!(env_entry(f, "B"), None);
    }
}
