//! Layered, per-action shortcut overrides. An omitted action inherits.
//! An explicit empty list disables all keys for that action.
use crate::{Binding, KeyChord};
use std::collections::BTreeMap;

pub type Overrides = BTreeMap<String, Vec<KeyChord>>;

#[derive(Clone, Copy, Debug)]
pub struct Action {
    pub name: &'static str,
    pub label: &'static str,
    pub default: &'static [&'static str],
}

impl Action {
    pub fn keys(self, overrides: &Overrides) -> Vec<KeyChord> {
        overrides.get(self.name).cloned().unwrap_or_else(|| {
            self.default
                .iter()
                .map(|s| s.parse().expect("valid built-in key"))
                .collect()
        })
    }
}

pub fn check(actions: &[Action], overrides: &Overrides) -> Result<(), String> {
    if let Some(key) = overrides
        .keys()
        .find(|name| !actions.iter().any(|a| a.name == name.as_str()))
    {
        return Err(format!("Unknown global shortcut {key}"));
    }
    let bindings: Vec<_> = actions
        .iter()
        .flat_map(|action| {
            action
                .keys(overrides)
                .into_iter()
                .map(|chord| (chord, action.label))
        })
        .zip(1..)
        .map(|((chord, label), id)| Binding {
            id,
            chord,
            description: label.into(),
        })
        .collect();
    crate::validate(&bindings)
}

#[cfg(all(feature = "native", any(target_os = "linux", windows)))]
pub fn resolve(
    actions: &[Action],
    overrides: &Overrides,
) -> Result<Vec<crate::Shortcut<&'static str>>, String> {
    check(actions, overrides)?;
    Ok(actions
        .iter()
        .flat_map(|action| {
            action
                .keys(overrides)
                .into_iter()
                .map(|chord| crate::Shortcut {
                    action: action.name,
                    chord,
                    description: action.label.into(),
                })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_overrides_mask_defaults_and_inherited_conflicts_are_rejected() {
        let actions = [
            Action {
                name: "show",
                label: "Show",
                default: &["Ctrl+Alt+Space"],
            },
            Action {
                name: "drag",
                label: "Drag",
                default: &[],
            },
        ];
        let mut values = Overrides::new();
        assert_eq!(actions[0].keys(&values)[0].to_string(), "Ctrl+Alt+Space");
        values.insert("drag".into(), vec!["Ctrl+Alt+Space".parse().unwrap()]);
        assert!(check(&actions, &values).is_err());
        values.insert("show".into(), vec![]);
        assert!(actions[0].keys(&values).is_empty());
        assert!(check(&actions, &values).is_ok());
        values.insert("other".into(), vec![]);
        assert!(check(&actions, &values).is_err());
    }
}
