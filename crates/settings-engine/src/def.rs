//! Settings definitions: typed values, validation, scopes, application hooks.
//!
//! The registry is the source of truth for setting shape. A definition without
//! a runtime application point is rejected at registration — no decorative
//! settings (spec §14.17).

use app_errors::{AppError, AppResult, ErrorCode, FieldError};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// Value types supported by the settings system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    Bool,
    Int,
    Float,
    String,
    Enum,
    Duration,
    Bytes,
    /// Reference to a vault secret (never a secret itself).
    SecretRef,
}

impl ValueType {
    /// Canonical tag persisted in DB (`value_type` column).
    pub const fn tag(self) -> &'static str {
        match self {
            ValueType::Bool => "bool",
            ValueType::Int => "int",
            ValueType::Float => "float",
            ValueType::String => "string",
            ValueType::Enum => "enum",
            ValueType::Duration => "duration",
            ValueType::Bytes => "bytes",
            ValueType::SecretRef => "secretref",
        }
    }

    /// Parses a tag.
    pub fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "bool" => ValueType::Bool,
            "int" => ValueType::Int,
            "float" => ValueType::Float,
            "string" => ValueType::String,
            "enum" => ValueType::Enum,
            "duration" => ValueType::Duration,
            "bytes" => ValueType::Bytes,
            "secretref" => ValueType::SecretRef,
            _ => return None,
        })
    }
}

/// Inclusive range constraint for numeric types.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Range {
    /// Minimum (inclusive).
    pub min: f64,
    /// Maximum (inclusive).
    pub max: f64,
}

/// Configuration scope for a stored value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    /// Application-wide default.
    Global,
    /// Per-protocol overrides (ssh, sftp, vnc, rdp, websocket, mosh, telnet, serial).
    Protocol,
    /// Per-server (profile) overrides.
    Server,
}

impl Scope {
    /// Canonical tag persisted with events/exports.
    pub const fn tag(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Protocol => "protocol",
            Scope::Server => "server",
        }
    }
}

/// When/how a setting takes effect (spec §14.17). Every definition must declare
/// one; the engine refuses definitions with `Unapplied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplicationPoint {
    /// Takes effect immediately for live consumers (renderer, UI theme).
    Immediate,
    /// Applies when the next connection is created.
    NewConnection,
    /// Applies to new connections and explicitly reconfigured sessions.
    ReconfigureExplicit,
    /// Applied at next authentication; may not weaken default security policy.
    SecurityCritical,
}

/// A setting definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingDef {
    /// Stable id (reverse-dotted, e.g. `terminal.font.size`).
    pub id: String,
    /// Value type.
    pub value_type: ValueType,
    /// Default value (tagged JSON, see `SettingValue`).
    pub default: Json,
    /// Inclusive numeric range for Int/Float.
    pub range: Option<Range>,
    /// Allowed variants for Enum.
    pub enum_variants: Option<Vec<String>>,
    /// Allowed scopes for this setting (which tiers may override).
    pub allowed_scopes: Vec<Scope>,
    /// Human description (i18n key in UI).
    pub description: String,
    /// Search keywords for the settings UI.
    pub keywords: Vec<String>,
    /// Where changes take effect.
    pub applies: ApplicationPoint,
}

impl SettingDef {
    /// Validates a candidate definition (id format, default type/shape match).
    pub fn validate_shape(&self) -> AppResult<()> {
        let mut problems = Vec::new();
        if self.id.is_empty() || self.id.starts_with('.') || self.id.ends_with('.') {
            problems.push(FieldError {
                field: "id".into(),
                problem: "malformed id".into(),
            });
        }
        if self.allowed_scopes.is_empty() {
            problems.push(FieldError {
                field: "allowed_scopes".into(),
                problem: "at least one scope required".into(),
            });
        }
        if let Err(e) = validate_value_against(
            self.value_type,
            self.range.as_ref(),
            self.enum_variants.as_deref(),
            &self.default,
        ) {
            problems.push(FieldError {
                field: "default".into(),
                problem: e,
            });
        }
        if !problems.is_empty() {
            return Err(AppError::invalid(problems));
        }
        Ok(())
    }

    /// Validates a candidate value against this definition; returns the
    /// normalized tagged value.
    pub fn validate_value(&self, v: &Json) -> AppResult<Json> {
        validate_value_against(
            self.value_type,
            self.range.as_ref(),
            self.enum_variants.as_deref(),
            v,
        )
        .map_err(|problem| {
            AppError::invalid(vec![FieldError {
                field: self.id.clone(),
                problem,
            }])
        })
    }
}

/// Validates `v` as a tagged value of `value_type`; returns normalized tagged JSON.
fn validate_value_against(
    vt: ValueType,
    range: Option<&Range>,
    variants: Option<&[String]>,
    v: &Json,
) -> Result<Json, String> {
    let (tag, payload) = match v {
        Json::Object(map) if map.len() == 2 && map.contains_key("t") && map.contains_key("v") => {
            (map["t"].as_str().unwrap_or(""), map["v"].clone())
        }
        _ => return Err("value must be tagged {{\"t\":type,\"v\":value}}".into()),
    };
    if tag != vt.tag() {
        return Err(format!(
            "type tag `{tag}` does not match declared `{}`",
            vt.tag()
        ));
    }
    match vt {
        ValueType::Bool => {
            if !payload.is_boolean() {
                return Err("expected boolean".into());
            }
        }
        ValueType::Int => {
            let n = payload.as_i64().ok_or("expected integer")?;
            if let Some(r) = range {
                if (n as f64) < r.min || (n as f64) > r.max {
                    return Err(format!("value {n} outside [{}, {}]", r.min, r.max));
                }
            }
        }
        ValueType::Float => {
            let n = payload.as_f64().ok_or("expected number")?;
            if let Some(r) = range {
                if n < r.min || n > r.max {
                    return Err(format!("value {n} outside [{}, {}]", r.min, r.max));
                }
            }
        }
        ValueType::String => {
            let s = payload.as_str().ok_or("expected string")?;
            if s.len() > 4096 {
                return Err("string too long".into());
            }
        }
        ValueType::Enum => {
            let s = payload.as_str().ok_or("expected enum string")?;
            let vars = variants.ok_or("enum definition missing variants")?;
            if !vars.iter().any(|x| x == s) {
                return Err(format!("`{s}` not in variants {vars:?}"));
            }
        }
        ValueType::Duration => {
            let n = payload
                .as_i64()
                .ok_or("expected duration in ms (integer)")?;
            if n < 0 {
                return Err("duration must be >= 0".into());
            }
            if let Some(r) = range {
                if (n as f64) < r.min || (n as f64) > r.max {
                    return Err(format!("duration {n}ms outside [{}, {}]", r.min, r.max));
                }
            }
        }
        ValueType::Bytes => {
            let n = payload.as_i64().ok_or("expected byte count (integer)")?;
            if n < 0 {
                return Err("bytes must be >= 0".into());
            }
        }
        ValueType::SecretRef => {
            let s = payload.as_str().ok_or("expected secret id string")?;
            if s.is_empty() {
                return Err("secret id must not be empty".into());
            }
        }
    }
    Ok(v.clone())
}

/// Effective-value reader result: value + which scope supplied it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effective {
    /// Setting id.
    pub id: String,
    /// Resolved tagged value.
    pub value: Json,
    /// Scope that supplied the value.
    pub from: Scope,
}

pub(crate) fn not_found(id: &str) -> AppError {
    AppError::new(ErrorCode::NotFound, format!("unknown setting id: {id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn font_def() -> SettingDef {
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
            keywords: vec!["font".into(), "terminal".into()],
            applies: ApplicationPoint::Immediate,
        }
    }

    #[test]
    fn valid_definition_passes_shape_check() {
        assert!(font_def().validate_shape().is_ok());
    }

    #[test]
    fn bad_default_type_rejected_at_registration() {
        let mut d = font_def();
        d.default = json!({"t":"bool","v":true});
        assert!(d.validate_shape().is_err());
    }

    #[test]
    fn out_of_range_value_rejected() {
        let d = font_def();
        assert!(d.validate_value(&json!({"t":"int","v":100})).is_err());
        assert!(d.validate_value(&json!({"t":"int","v":20})).is_ok());
    }

    #[test]
    fn untagged_value_rejected() {
        let d = font_def();
        assert!(d.validate_value(&json!(14)).is_err());
    }

    #[test]
    fn enum_variant_enforced() {
        let d = SettingDef {
            id: "general.theme".into(),
            value_type: ValueType::Enum,
            default: json!({"t":"enum","v":"system"}),
            range: None,
            enum_variants: Some(vec!["system".into(), "light".into(), "dark".into()]),
            allowed_scopes: vec![Scope::Global],
            description: "Theme".into(),
            keywords: vec![],
            applies: ApplicationPoint::Immediate,
        };
        assert!(d.validate_value(&json!({"t":"enum","v":"neon"})).is_err());
        assert!(d.validate_value(&json!({"t":"enum","v":"dark"})).is_ok());
    }

    #[test]
    fn type_tag_must_match_declaration() {
        let d = font_def();
        assert!(d.validate_value(&json!({"t":"string","v":"14"})).is_err());
    }
}
