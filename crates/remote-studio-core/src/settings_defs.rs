//! Builtin setting definitions exposed to the settings engine (P1-05).
//!
//! Only real, engine-validated definitions; ranges match UI needs.

use serde_json::json;
use settings_engine::def::{ApplicationPoint, Range, Scope, SettingDef, ValueType};

/// The builtin definitions shipped with the app shell.
pub fn builtin_defs() -> Vec<SettingDef> {
    vec![
        SettingDef {
            id: "terminal.font.size".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":14}),
            range: Some(Range {
                min: 8.0,
                max: 48.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "Terminal font size".into(),
            keywords: vec!["font".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "terminal.scrollback.lines".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":5000}),
            range: Some(Range {
                min: 100.0,
                max: 100_000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Scrollback buffer lines".into(),
            keywords: vec!["scrollback".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "terminal.cursor.blink".into(),
            value_type: ValueType::Bool,
            default: json!({"t":"bool","v":true}),
            range: None,
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Cursor blinks while terminal focused".into(),
            keywords: vec!["cursor".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "connections.connect_timeout_ms".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":15000}),
            range: Some(Range {
                min: 1000.0,
                max: 120000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server, Scope::Protocol],
            description: "TCP connect timeout in milliseconds".into(),
            keywords: vec!["timeout".into(), "connect".into()],
            applies: ApplicationPoint::NewConnection,
        },
        SettingDef {
            id: "connections.handshake_timeout_ms".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":20000}),
            range: Some(Range {
                min: 1000.0,
                max: 120000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server, Scope::Protocol],
            description: "Auth/handshake budget in milliseconds".into(),
            keywords: vec!["timeout".into(), "handshake".into(), "auth".into()],
            applies: ApplicationPoint::NewConnection,
        },
        SettingDef {
            id: "connections.read_timeout_ms".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":0}),
            range: Some(Range {
                min: 0.0,
                max: 3600000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server, Scope::Protocol],
            description: "Per-read deadline in milliseconds (0 = none)".into(),
            keywords: vec!["timeout".into(), "read".into()],
            applies: ApplicationPoint::NewConnection,
        },
        SettingDef {
            id: "connections.keepalive_interval_s".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":30}),
            range: Some(Range {
                min: 0.0,
                max: 3600.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server, Scope::Protocol],
            description: "Keepalive probe interval seconds (0 disables)".into(),
            keywords: vec!["keepalive".into()],
            applies: ApplicationPoint::NewConnection,
        },
        SettingDef {
            id: "security.host_key_policy".into(),
            value_type: ValueType::Enum,
            default: json!({"t":"enum","v":"tofu"}),
            range: None,
            enum_variants: Some(vec!["tofu".into(), "strict".into()]),
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "Host key verification policy".into(),
            keywords: vec!["security".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "transfer.concurrency".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":3}),
            range: Some(Range { min: 1.0, max: 8.0 }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Parallel SFTP transfer limit".into(),
            keywords: vec!["transfer".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "transfer.overwrite.confirm".into(),
            value_type: ValueType::Bool,
            default: json!({"t":"bool","v":true}),
            range: None,
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Confirm before overwriting files on transfer".into(),
            keywords: vec!["overwrite".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "monitoring.poll_interval_s".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":5}),
            range: Some(Range {
                min: 2.0,
                max: 600.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "Monitor poll interval in seconds".into(),
            keywords: vec!["monitor".into(), "poll".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "automation.timeout_ms".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":30000}),
            range: Some(Range {
                min: 1000.0,
                max: 600000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Automation run timeout in milliseconds".into(),
            keywords: vec!["automation".into(), "timeout".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "monitoring.alert.cpu_pct".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":90}),
            range: Some(Range {
                min: 1.0,
                max: 100.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "CPU usage alert threshold (percent)".into(),
            keywords: vec!["monitor".into(), "alert".into(), "cpu".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "monitoring.alert.mem_pct".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":90}),
            range: Some(Range {
                min: 1.0,
                max: 100.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "Memory usage alert threshold (percent)".into(),
            keywords: vec!["monitor".into(), "alert".into(), "memory".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "monitoring.alert.disk_pct".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":95}),
            range: Some(Range {
                min: 1.0,
                max: 100.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server],
            description: "Disk usage alert threshold (percent, any mount)".into(),
            keywords: vec!["monitor".into(), "alert".into(), "disk".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "logging.level".into(),
            value_type: ValueType::Enum,
            default: json!({"t":"enum","v":"warn"}),
            range: None,
            enum_variants: Some(vec![
                "error".into(),
                "warn".into(),
                "info".into(),
                "debug".into(),
            ]),
            allowed_scopes: vec![Scope::Global],
            description: "Diagnostics storage level: minimum error severity persisted".into(),
            keywords: vec!["log".into(), "diagnostics".into(), "level".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "security.lock.auto_lock_s".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":300}),
            range: Some(Range {
                min: 0.0,
                max: 3600.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Auto-lock the vault after N seconds of inactivity (0 = off)".into(),
            keywords: vec!["lock".into(), "security".into(), "vault".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "security.clipboard.auto_clear_s".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":60}),
            range: Some(Range {
                min: 0.0,
                max: 600.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Clear the clipboard N seconds after a secret copy (0 = off)".into(),
            keywords: vec!["clipboard".into(), "security".into(), "clear".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "notifications.transfers".into(),
            value_type: ValueType::Bool,
            default: json!({"t":"bool","v":true}),
            range: None,
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Show transfer completion notifications".into(),
            keywords: vec!["notification".into(), "transfer".into(), "alert".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "general.theme".into(),
            value_type: ValueType::Enum,
            default: json!({"t":"enum","v":"system"}),
            range: None,
            enum_variants: Some(vec!["system".into(), "light".into(), "dark".into()]),
            allowed_scopes: vec![Scope::Global],
            description: "App color scheme".into(),
            keywords: vec!["theme".into(), "appearance".into(), "dark".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "general.ui.density".into(),
            value_type: ValueType::Enum,
            default: json!({"t":"enum","v":"default"}),
            range: None,
            enum_variants: Some(vec!["default".into(), "compact".into()]),
            allowed_scopes: vec![Scope::Global],
            description: "UI density: list/row sizing".into(),
            keywords: vec!["density".into(), "ui".into(), "compact".into()],
            applies: ApplicationPoint::Immediate,
        },
        SettingDef {
            id: "editor.max_bytes".into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":1_000_000}),
            range: Some(Range {
                min: 1024.0,
                max: 64_000_000.0,
            }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: "Max remote file size the editor will open (bytes)".into(),
            keywords: vec!["editor".into(), "sftp".into(), "limit".into()],
            applies: ApplicationPoint::Immediate,
        },
    ]
}

#[cfg(test)]
mod editor_max_bytes_tests {
    use super::*;

    #[test]
    fn editor_max_bytes_def_is_global_immediate_int() {
        let defs = builtin_defs();
        let d = defs
            .iter()
            .find(|d| d.id == "editor.max_bytes")
            .expect("editor.max_bytes def exists");
        assert_eq!(d.value_type, ValueType::Int);
        assert_eq!(d.allowed_scopes, vec![Scope::Global]);
        assert_eq!(d.applies, ApplicationPoint::Immediate);
        assert_eq!(d.default, json!({"t":"int","v":1_000_000}));
        let r = d.range.expect("range present");
        assert_eq!((r.min, r.max), (1024.0, 64_000_000.0));
    }
}
