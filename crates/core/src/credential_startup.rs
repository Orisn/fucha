//! Process-wide, first-use-only selection of the credential backend.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CredentialModeAlreadySelected;

impl std::fmt::Display for CredentialModeAlreadySelected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("credential mode was already selected")
    }
}

impl std::error::Error for CredentialModeAlreadySelected {}

#[derive(Clone, Copy)]
enum Mode {
    Legacy,
    Disabled,
}

pub(super) struct Startup(OnceLock<Mode>);

impl Startup {
    pub(super) const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The managed caller must choose this before any credential operation, even on another thread.
    pub(super) fn disable(&self) -> Result<(), CredentialModeAlreadySelected> {
        self.0
            .set(Mode::Disabled)
            .map_err(|_| CredentialModeAlreadySelected)
    }

    /// First legitimate use by an unchanged caller keeps the legacy default.
    pub(super) fn allows_legacy(&self) -> bool {
        matches!(self.0.get_or_init(|| Mode::Legacy), Mode::Legacy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_selection_cannot_be_replaced_or_bypassed_by_a_second_thread() {
        let boot = Startup::new();
        assert!(boot.disable().is_ok());
        std::thread::scope(|s| {
            s.spawn(|| assert!(!boot.allows_legacy()));
        });
        assert_eq!(boot.disable(), Err(CredentialModeAlreadySelected));
    }

    #[test]
    fn late_managed_selection_refuses_to_continue() {
        let boot = Startup::new();
        assert!(boot.allows_legacy());
        assert_eq!(boot.disable(), Err(CredentialModeAlreadySelected));
        assert!(boot.allows_legacy());
    }

    #[test]
    fn racing_first_uses_cannot_both_win() {
        for _ in 0..64 {
            let boot = Startup::new();
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                let legacy = s.spawn(|| {
                    start.wait();
                    boot.allows_legacy()
                });
                start.wait();
                let disabled = boot.disable().is_ok();
                assert_eq!(legacy.join().unwrap(), !disabled);
                assert_eq!(boot.allows_legacy(), !disabled);
            });
        }
    }
}
