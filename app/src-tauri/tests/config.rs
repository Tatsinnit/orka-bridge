use tauri::utils::config::{Updater, WebviewUrl};

include!("../app_commands.rs");

macro_rules! command_names {
    ($($command:ident),* $(,)?) => {
        &[$(stringify!($command)),*]
    };
}

const APP_COMMANDS: &[&str] = with_app_commands!(command_names);

#[test]
fn native_window_uses_local_assets_and_fits_a_laptop() {
    let config: tauri::Config = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(config.identifier, "ai.orka.bridge");
    assert_eq!(config.app.windows.len(), 1);
    let window = &config.app.windows[0];
    assert_eq!(window.label, "main");
    assert_eq!(window.title, "Bridge");
    assert!(matches!(&window.url, WebviewUrl::App(path) if path.to_str() == Some("index.html")));
    assert!(window.decorations && window.resizable && !window.fullscreen);
    assert_eq!(window.min_width, Some(540.0));
    assert_eq!(window.min_height, Some(640.0));
    assert!(window.width >= 960.0 && window.height >= 640.0);
    assert!(!config.app.with_global_tauri);
    assert_eq!(
        serde_json::to_value(&config.app.security.capabilities).unwrap(),
        serde_json::json!([{
            "identifier": "engine",
            "description": "Typed engine and setup access from the main window only.",
            "windows": ["main"],
            "permissions": ["engine", "setup", "core:window:allow-start-dragging", "core:window:allow-internal-toggle-maximize", "core:window:allow-minimize", "core:window:allow-toggle-maximize", "core:window:allow-is-maximized", "core:window:allow-close"],
            "local": true
        }])
    );
    // No implicit capability files may widen these finite command grants.
    assert!(!std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("capabilities")
        .exists());
    assert_eq!(config.app.security.csp.as_ref().unwrap().to_string(),
        "default-src 'self'; connect-src ipc: http://ipc.localhost; style-src 'self'; font-src 'self'; object-src 'none'; frame-src 'none'; form-action 'none'");
    assert!(matches!(
        config.bundle.create_updater_artifacts,
        Updater::Bool(false)
    ));
}

#[test]
fn release_context_embeds_fonts_and_all_license_notices() {
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    assert_eq!(context.config().identifier, "ai.orka.bridge");
    let assets = context.assets();
    for name in [
        "index.html",
        "licenses/shell-MIT.txt",
        "licenses/Orka-MIT.txt",
        "licenses/Tauri-API-MIT.txt",
        "licenses/Inter-OFL.txt",
        "licenses/JetBrains-Mono-OFL.txt",
        "licenses/Geist-OFL.txt",
        "licenses/Geist-Mono-OFL.txt",
        "licenses/git2-MIT.txt",
        "licenses/libgit2-COPYING.txt",
        "licenses/libz-sys-MIT.txt",
        "licenses/zlib-LICENSE.txt",
        "licenses/sha1-MIT.txt",
        "licenses/tauri-plugin-dialog-MIT.txt",
        "licenses/tauri-plugin-fs-MIT.txt",
        "licenses/rfd-MIT.txt",
    ] {
        assert!(!assets
            .get(&name.into())
            .unwrap_or_else(|| panic!("missing asset: {name}"))
            .is_empty());
    }
    let names: Vec<_> = assets.iter().map(|(name, _)| name.into_owned()).collect();
    for font in ["geist-latin-", "geist-mono-latin-"] {
        assert!(names
            .iter()
            .any(|name| name.contains(font) && name.ends_with(".woff2")));
    }
}

fn allowed_commands(permission_files: &[&str]) -> Result<Vec<String>, String> {
    use std::collections::BTreeSet;

    let mut identifiers = BTreeSet::new();
    let mut commands = Vec::new();
    for source in permission_files {
        let file: tauri::utils::acl::manifest::PermissionFile =
            toml::from_str(source).map_err(|_| "permission must be valid TOML".to_owned())?;
        if file.default.is_some() || !file.set.is_empty() {
            return Err("app permission files must not define default or set entries".to_owned());
        }
        for permission in file.permission {
            if !identifiers.insert(permission.identifier.clone()) {
                return Err(format!(
                    "permission {} is duplicated",
                    permission.identifier
                ));
            }
            if !permission.commands.deny.is_empty() {
                return Err(format!(
                    "permission {} must not deny app commands",
                    permission.identifier
                ));
            }
            if permission.commands.allow.is_empty() {
                return Err(format!(
                    "permission {} has no allowed commands",
                    permission.identifier
                ));
            }
            commands.extend(permission.commands.allow);
        }
    }
    let expected = BTreeSet::from(["engine".to_owned(), "setup".to_owned()]);
    if identifiers != expected {
        return Err("app permissions must define engine and setup exactly once".to_owned());
    }
    Ok(commands)
}

fn validate_permission_tree(permissions_dir: &std::path::Path) -> Result<(), String> {
    let autogenerated = permissions_dir.join("autogenerated");
    if std::fs::symlink_metadata(&autogenerated)
        .map_err(|_| "permissions/autogenerated must exist".to_owned())?
        .file_type()
        .is_symlink()
        || !autogenerated.is_dir()
    {
        return Err("permissions/autogenerated must be a real directory".to_owned());
    }

    let mut root_entries = Vec::new();
    for entry in std::fs::read_dir(permissions_dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "permission entry name must be Unicode".to_owned())?;
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_symlink()
        {
            return Err(format!("permission entry {name} must not be a symlink"));
        }
        root_entries.push(name);
    }
    root_entries.sort();
    if root_entries != ["autogenerated", "engine.toml", "setup.toml"] {
        return Err(
            "only engine.toml, setup.toml and autogenerated may be in permissions".to_owned(),
        );
    }

    let mut generated_files = Vec::new();
    for entry in std::fs::read_dir(autogenerated).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "generated permission name must be Unicode".to_owned())?;
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err(format!(
                "generated permission {name} must be a regular file"
            ));
        }
        generated_files.push(name);
    }
    generated_files.sort();
    let mut expected: Vec<_> = APP_COMMANDS
        .iter()
        .map(|command| format!("{command}.toml"))
        .collect();
    expected.sort();
    if generated_files != expected {
        return Err("generated permissions must match app commands".to_owned());
    }
    Ok(())
}

#[test]
fn app_permission_sets_and_defaults_are_rejected() {
    let set = r#"
[[permission]]
identifier = "engine"
description = "Engine commands."
commands.allow = ["engine_call"]

[[permission]]
identifier = "setup"
description = "Setup commands."
commands.allow = ["setup_status"]

[[set]]
identifier = "setup"
description = "A set that shadows the setup permission."
permissions = ["setup", "dialog:allow-message"]
"#;
    let default = r#"
[default]
description = "A default that widens setup."
permissions = ["setup", "dialog:allow-message"]
"#;
    for permissions in [set, default] {
        assert_eq!(
            allowed_commands(&[permissions]).unwrap_err(),
            "app permission files must not define default or set entries"
        );
    }
}

#[test]
fn extra_permission_files_are_rejected() {
    let temporary = tempfile::tempdir().unwrap();
    let permissions = temporary.path();
    std::fs::create_dir(permissions.join("autogenerated")).unwrap();
    std::fs::write(permissions.join("engine.toml"), "").unwrap();
    std::fs::write(permissions.join("setup.toml"), "").unwrap();
    for command in APP_COMMANDS {
        std::fs::write(
            permissions
                .join("autogenerated")
                .join(format!("{command}.toml")),
            "",
        )
        .unwrap();
    }
    std::fs::write(permissions.join("extra.toml"), "").unwrap();
    assert_eq!(
        validate_permission_tree(permissions).unwrap_err(),
        "only engine.toml, setup.toml and autogenerated may be in permissions"
    );
    std::fs::remove_file(permissions.join("extra.toml")).unwrap();
    std::fs::write(
        permissions.join("autogenerated/extra.toml"),
        r#"[[set]]
identifier = "setup"
description = "A generated set that shadows setup."
permissions = ["setup", "dialog:allow-message"]
"#,
    )
    .unwrap();
    assert_eq!(
        validate_permission_tree(permissions).unwrap_err(),
        "generated permissions must match app commands"
    );
}

#[test]
fn duplicate_app_permission_identifiers_are_rejected() {
    let permissions = r#"
[[permission]]
identifier = "engine"
description = "Engine commands."
commands.allow = ["engine_call"]

[[permission]]
identifier = "setup"
description = "Setup commands."
commands.allow = ["setup_status"]

[[permission]]
identifier = "setup"
description = "A later definition that widens setup."
commands.allow = ["setup_status", "plugin:dialog|message"]
"#;
    assert_eq!(
        allowed_commands(&[permissions]).unwrap_err(),
        "permission setup is duplicated"
    );
}

#[test]
fn app_commands_are_granted_only_to_local_main_window() {
    use tauri::ipc::Origin;
    let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let authority = context.runtime_authority_mut();
    let permissions_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("permissions");
    validate_permission_tree(&permissions_dir).unwrap_or_else(|error| panic!("{error}"));
    let mut commands = allowed_commands(&[
        include_str!("../permissions/engine.toml"),
        include_str!("../permissions/setup.toml"),
    ])
    .unwrap_or_else(|error| panic!("{error}"));
    let command_count = commands.len();
    commands.sort_unstable();
    commands.dedup();
    assert_eq!(commands.len(), command_count, "command grant is duplicated");

    let mut app_commands = APP_COMMANDS.to_vec();
    let app_command_count = app_commands.len();
    app_commands.sort_unstable();
    app_commands.dedup();
    assert_eq!(
        app_commands.len(),
        app_command_count,
        "app command is duplicated"
    );
    assert_eq!(
        commands, app_commands,
        "command grants must match app commands"
    );

    for command in app_commands {
        assert!(authority
            .resolve_access(command, "main", "main", &Origin::Local)
            .is_some());
        assert!(authority
            .resolve_access(command, "other", "other", &Origin::Local)
            .is_none());
        assert!(authority
            .resolve_access(
                command,
                "main",
                "main",
                &Origin::Remote {
                    url: "https://example.com".parse().unwrap()
                }
            )
            .is_none());
    }
    for command in [
        "agent_chat",
        "agent_chat_request",
        "agent_chat_delete",
        "plugin:dialog|message",
        "plugin:dialog|open",
        "plugin:dialog|save",
        "plugin:fs|read_file",
        "plugin:fs|write_file",
    ] {
        assert!(authority
            .resolve_access(command, "main", "main", &Origin::Local)
            .is_none());
    }
}

#[test]
fn a_dashboard_window_reaches_no_command_of_bridge_or_tauri() {
    use tauri::ipc::Origin;
    let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let authority = context.runtime_authority_mut();
    // Every command Bridge registers, from the one list the manifest is built from.
    let mut commands: Vec<String> = APP_COMMANDS.iter().map(|&c| c.to_owned()).collect();
    assert!(commands.len() > 50 && commands.iter().any(|c| c == "dashboard_open"));
    commands.extend(
        [
            "plugin:window|start_dragging",
            "plugin:window|internal_toggle_maximize",
            "plugin:window|minimize",
            "plugin:window|toggle_maximize",
            "plugin:window|is_maximized",
            "plugin:window|close",
            "plugin:window|create",
            "plugin:webview|create_webview_window",
            "plugin:event|listen",
            "plugin:event|emit",
            "plugin:app|version",
            "plugin:path|resolve_directory",
            "plugin:dialog|open",
        ]
        .map(str::to_owned),
    );
    let proxy = Origin::Remote {
        url: "http://127.0.0.1:49152/".parse().unwrap(),
    };
    for command in &commands {
        for origin in [&proxy, &Origin::Local] {
            assert!(
                authority
                    .resolve_access(command, "dashboard-0", "dashboard-0", origin)
                    .is_none(),
                "{command}"
            );
        }
        // Nor does the main window's grant extend to the dashboard's remote origin.
        assert!(authority
            .resolve_access(command, "main", "main", &proxy)
            .is_none());
    }
}

#[test]
fn title_bar_window_controls_are_the_only_window_grants() {
    use tauri::ipc::Origin;
    let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let authority = context.runtime_authority_mut();
    for command in [
        "plugin:window|start_dragging",
        "plugin:window|internal_toggle_maximize",
        "plugin:window|minimize",
        "plugin:window|toggle_maximize",
        "plugin:window|is_maximized",
        "plugin:window|close",
    ] {
        assert!(authority
            .resolve_access(command, "main", "main", &Origin::Local)
            .is_some());
        assert!(authority
            .resolve_access(command, "other", "other", &Origin::Local)
            .is_none());
        assert!(authority
            .resolve_access(
                command,
                "main",
                "main",
                &Origin::Remote {
                    url: "https://example.com".parse().unwrap()
                }
            )
            .is_none());
    }
    // The page can move and size its own window, never reshape or destroy it.
    for command in [
        "plugin:window|set_decorations",
        "plugin:window|set_size",
        "plugin:window|set_position",
        "plugin:window|set_title",
        "plugin:window|destroy",
        "plugin:window|hide",
        "plugin:window|create",
    ] {
        assert!(authority
            .resolve_access(command, "main", "main", &Origin::Local)
            .is_none());
    }
}

#[test]
fn windows_window_draws_its_own_title_bar_and_otherwise_matches_the_shared_window() {
    // Tauri merges tauri.windows.conf.json over tauri.conf.json when building for Windows.
    // Arrays are replaced whole, so the Windows window must repeat every shared setting.
    let base: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let windows: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.windows.conf.json")).unwrap();
    assert_eq!(
        windows.as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["app"]
    );
    assert_eq!(
        windows["app"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        vec!["windows"]
    );
    let mut expected = base["app"]["windows"].clone();
    expected[0]["decorations"] = serde_json::Value::Bool(false);
    assert_eq!(windows["app"]["windows"], expected);
}
