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
            id: "connection.keepalive.interval".into(),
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
            applies: ApplicationPoint::Immediate,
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
    ]
}
