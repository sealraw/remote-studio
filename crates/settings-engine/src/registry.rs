//! Registry: validated collection of setting definitions.

use std::collections::HashMap;

use app_errors::{AppError, AppResult, ErrorCode};

use crate::def::SettingDef;

/// Immutable registry of definitions.
#[derive(Debug, Clone)]
pub struct Registry {
    defs: HashMap<String, SettingDef>,
}

impl Registry {
    /// Creates a registry, validating each definition; duplicate ids rejected.
    pub fn new(defs: Vec<SettingDef>) -> AppResult<Self> {
        let mut map = HashMap::new();
        for d in defs {
            d.validate_shape()?;
            if map.insert(d.id.clone(), d).is_some() {
                return Err(AppError::new(
                    ErrorCode::InvalidInput,
                    format!("duplicate setting id: {}", map.len()),
                ));
            }
        }
        Ok(Self { defs: map })
    }

    /// Fetches a definition or `NotFound`.
    pub fn def(&self, id: &str) -> AppResult<&SettingDef> {
        self.defs.get(id).ok_or_else(|| crate::def::not_found(id))
    }

    /// All ids (sorted).
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.defs.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Number of registered settings.
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::def::{ApplicationPoint, Scope, ValueType};
    use serde_json::json;

    fn d(id: &str) -> SettingDef {
        SettingDef {
            id: id.into(),
            value_type: ValueType::Bool,
            default: json!({"t":"bool","v":false}),
            range: None,
            enum_variants: None,
            allowed_scopes: vec![Scope::Global],
            description: String::new(),
            keywords: vec![],
            applies: ApplicationPoint::Immediate,
        }
    }

    #[test]
    fn duplicate_ids_rejected() {
        assert!(Registry::new(vec![d("a"), d("a")]).is_err());
    }

    #[test]
    fn unknown_id_is_not_found() {
        let r = Registry::new(vec![d("a")]).unwrap();
        let e = r.def("b").unwrap_err();
        assert_eq!(e.code, app_errors::ErrorCode::NotFound);
    }

    #[test]
    fn ids_sorted() {
        let r = Registry::new(vec![d("b"), d("a")]).unwrap();
        assert_eq!(r.ids(), vec!["a".to_string(), "b".to_string()]);
    }
}
