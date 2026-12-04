//! Native-owned help destinations. Renderer input selects a topic, never a URL.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HelpTopic {
    Virtualization,
    Hypervisor,
    Workspace,
    GithubCliInstall,
    GithubSignIn,
    OpenaiKey,
    AnthropicKey,
}
impl HelpTopic {
    fn url(self) -> &'static str {
        match self {
            Self::Virtualization => "https://support.microsoft.com/en-us/windows/experience/enable-virtualization-on-windows",
            Self::Hypervisor => "https://learn.microsoft.com/en-us/dotnet/maui/android/emulator/hardware-acceleration?view=net-maui-10.0",
            Self::Workspace => "https://github.com/orka-agents/orka-bridge/blob/main/CONTRIBUTING.md",
            Self::GithubCliInstall => "https://cli.github.com/",
            Self::GithubSignIn => "https://cli.github.com/manual/gh_auth_login",
            Self::OpenaiKey => "https://platform.openai.com/api-keys",
            Self::AnthropicKey => "https://console.anthropic.com/settings/keys",
        }
    }
}
#[cfg(any(all(test, unix), target_os = "macos"))]
fn help_command(command: &mut std::process::Command) -> std::io::Result<std::process::ExitStatus> {
    let mut child = crate::runtime::spawn_guard::run_blocking(|| command.spawn())?;
    child.wait()
}
pub fn open_help(topic: HelpTopic) -> Result<(), &'static str> {
    let url = topic.url();
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let url: Vec<_> = url.encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if result as isize > 32 {
            return Ok(());
        }
    }
    #[cfg(target_os = "macos")]
    if help_command(std::process::Command::new("/usr/bin/open").arg(url))
        .is_ok_and(|status| status.success())
    {
        return Ok(());
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = url;
    Err("Could not open setup help.")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn help_spawn_cannot_enter_the_private_descriptor_window() {
        let held = crate::runtime::spawn_guard::tests::hold();
        let (entered, ready) = std::sync::mpsc::channel();
        let (finished, result) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            entered.send(()).unwrap();
            let outcome = help_command(&mut std::process::Command::new(
                "/nonexistent/fixture-opener",
            ));
            finished.send(outcome).unwrap();
        });
        ready.recv().unwrap();
        let during_setup = result.recv_timeout(std::time::Duration::from_millis(100));
        drop(held);
        thread.join().unwrap();
        assert!(
            matches!(
                during_setup,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "help attempted a spawn inside the descriptor window"
        );
        assert_eq!(
            result.recv().unwrap().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
    #[test]
    fn help_accepts_only_fixed_topics_and_routes_to_owned_destinations() {
        for (topic, expected) in [
            ("virtualization", "https://support.microsoft.com/en-us/windows/experience/enable-virtualization-on-windows"),
            ("hypervisor", "https://learn.microsoft.com/en-us/dotnet/maui/android/emulator/hardware-acceleration?view=net-maui-10.0"),
            ("workspace", "https://github.com/orka-agents/orka-bridge/blob/main/CONTRIBUTING.md"),
            ("githubCliInstall", "https://cli.github.com/"),
            ("githubSignIn", "https://cli.github.com/manual/gh_auth_login"),
            ("openaiKey", "https://platform.openai.com/api-keys"),
            ("anthropicKey", "https://console.anthropic.com/settings/keys"),
        ] {
            let topic: HelpTopic = serde_json::from_value(serde_json::json!(topic)).unwrap();
            assert_eq!(topic.url(), expected);
        }
        for input in [
            "https://example.com",
            "file:///etc/passwd",
            "workspace;calc.exe",
            "github_cli_install",
            "githubSignIn ",
            "unknown",
            "",
        ] {
            assert!(serde_json::from_value::<HelpTopic>(serde_json::json!(input)).is_err());
        }
    }
}

/// Finite facts for Copy details for help: this build, this computer's system and whether
/// the engine bundled with the app is all there. No paths, user names, tokens or file contents.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpFacts {
    pub app_version: &'static str,
    /// The first 12 hex digits of the commit a CI build came from; local builds record none.
    pub build_commit: Option<&'static str>,
    pub os: HelpOs,
    /// The product version, such as 10.0.26100 or 15.3; None when it couldn't be read.
    pub os_version: Option<String>,
    pub bundle: BundledFiles,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HelpOs {
    Windows,
    Macos,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BundledFiles {
    Complete,
    Incomplete,
    /// This build has no bundled engine to check, or its resource folder is unknown.
    NotChecked,
}
/// Only a full 40-digit lowercase hex commit is recorded, shortened to 12.
fn short_commit(value: Option<&'static str>) -> Option<&'static str> {
    value
        .filter(|commit| {
            commit.len() == 40
                && commit
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .map(|commit| &commit[..12])
}
pub fn help_facts(resources: Option<&std::path::Path>) -> HelpFacts {
    HelpFacts {
        app_version: env!("CARGO_PKG_VERSION"),
        build_commit: short_commit(option_env!("GITHUB_SHA")),
        os: if cfg!(windows) {
            HelpOs::Windows
        } else if cfg!(target_os = "macos") {
            HelpOs::Macos
        } else {
            HelpOs::Other
        },
        os_version: crate::local_vm::native::host_version(),
        bundle: match crate::local_vm::native::bundled_files_complete(resources) {
            Some(true) => BundledFiles::Complete,
            Some(false) => BundledFiles::Incomplete,
            None => BundledFiles::NotChecked,
        },
    }
}
#[cfg(test)]
mod help_facts_tests {
    use super::*;
    #[test]
    fn only_a_full_hex_commit_is_recorded_and_shortened() {
        let full = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short_commit(Some(full)), Some("0123456789ab"));
        for value in [
            None,
            Some(""),
            Some("0123456789ab"),
            Some("ZZ23456789abcdef0123456789abcdef01234567"),
        ] {
            assert_eq!(short_commit(value), None);
        }
    }
    #[test]
    fn facts_serialize_as_the_renderer_validates_them() {
        let value = serde_json::to_value(help_facts(None)).unwrap();
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["appVersion", "buildCommit", "bundle", "os", "osVersion"]
        );
        assert_eq!(value["appVersion"], env!("CARGO_PKG_VERSION"));
        // With no resource folder nothing can be checked, on every platform.
        assert_eq!(value["bundle"], "notChecked");
    }
}
