//! The model of the Extensions page (design-v4 section 6, WI-059). It has no GPUI.
//!
//! The page edits one layer file, `settings.json`, in three places:
//!
//! - `packages`: the list of package sources (a text, or an object with a `source`).
//! - `perryExtensionFlags`: one entry for each flag that an extension registers.
//! - The settings key of an extension that has the Perry `package.json` convention.
//!
//! [`build`] makes the form fields for the flags and the settings of all extensions. A flag is a
//! field with the path `["perryExtensionFlags", <flag>]`. A setting is a field of the extension
//! schema with the settings key in front of its path. All fields of one extension have one
//! group, so the form shows one card for each extension.

use std::collections::HashSet;

use perry_protocol::{
    EXTENSION_FLAGS_KEY, ExtensionFlag, ExtensionInfo, ExtensionsInfo, FlagKind, PackageInfo,
};
use serde_json::{Map, Value};

use super::schema_form::{Field, FieldKind, build_fields};

/// The longest package source that the page accepts.
const MAX_SOURCE: usize = 512;

/// What [`build`] makes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Built {
    /// The fields of all extensions that have options.
    pub fields: Vec<Field>,
    /// The groups in order, each with the note that shows under the title of the card.
    pub cards: Vec<Card>,
    /// The extensions that have no option. The page lists them in one short card.
    pub plain: Vec<ExtensionInfo>,
}

/// The card of one extension that has options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The name of the form group.
    pub group: String,
    /// Source, commands and tools in one line.
    pub note: String,
}

/// The name of an extension for the user: the package name for an `npm:` source, the last part
/// of a `git:` source or a path, else the file name.
pub fn title_of(ext: &ExtensionInfo) -> String {
    let source = ext.source.trim();
    let last = |s: &str| {
        s.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".git")
            .to_owned()
    };
    let name = if let Some(rest) = source.strip_prefix("npm:") {
        // `@scope/name@1.2.0` and `name@1.2.0`: remove the version, keep the scope.
        let (scope, name) = match rest.strip_prefix('@') {
            Some(scoped) => match scoped.split_once('/') {
                Some((scope, name)) => (format!("@{scope}/"), name),
                None => (String::new(), scoped),
            },
            None => (String::new(), rest),
        };
        format!("{scope}{}", name.split('@').next().unwrap_or(name))
    } else if source.starts_with("git:") || source.starts_with("http") {
        last(source.split('@').next().unwrap_or(source))
    } else if source.starts_with('/') || source.starts_with('.') {
        last(source)
    } else {
        String::new()
    };
    if !name.is_empty() {
        return name;
    }
    let file = last(&ext.path);
    if file.is_empty() {
        ext.path.clone()
    } else {
        file
    }
}

/// The note under the title of a card: where the extension comes from, its commands and tools.
pub fn note_of(ext: &ExtensionInfo) -> String {
    let mut parts = Vec::new();
    if !ext.source.is_empty() {
        let scope = if ext.scope.is_empty() {
            String::new()
        } else {
            format!(" ({})", ext.scope)
        };
        parts.push(format!("{}{scope}", ext.source));
    } else {
        parts.push(ext.path.clone());
    }
    if !ext.commands.is_empty() {
        let list: Vec<String> = ext
            .commands
            .iter()
            .map(|c| format!("/{}", c.name))
            .collect();
        parts.push(format!("Commands: {}", list.join(", ")));
    }
    if !ext.tools.is_empty() {
        let list: Vec<&str> = ext.tools.iter().map(|t| t.name.as_str()).collect();
        parts.push(format!("Tools: {}", list.join(", ")));
    }
    parts.join(" · ")
}

fn flag_field(flag: &ExtensionFlag, group: &str) -> Field {
    Field {
        path: vec![EXTENSION_FLAGS_KEY.to_owned(), flag.name.clone()],
        title: format!("--{}", flag.name),
        description: Some(
            flag.description
                .clone()
                .unwrap_or_else(|| "A flag of this extension.".to_owned()),
        ),
        default: flag.default.clone(),
        kind: match flag.kind {
            FlagKind::Boolean => FieldKind::Bool,
            FlagKind::String => FieldKind::Text,
        },
        group: group.to_owned(),
        warning: None,
        forced: None,
    }
}

/// A name that no earlier card has. The same package can load two extension files.
fn unique(name: String, used: &HashSet<String>) -> String {
    if !used.contains(&name) {
        return name;
    }
    (2..)
        .map(|n| format!("{name} ({n})"))
        .find(|candidate| !used.contains(candidate))
        .expect("an unused name exists")
}

/// Make the fields and the cards. A bundled extension has no option and goes to `plain`. A flag
/// name that two extensions register has one field, under the first extension.
pub fn build(info: &ExtensionsInfo) -> Built {
    let mut out = Built::default();
    let mut used_groups = HashSet::new();
    let mut used_flags: HashSet<String> = HashSet::new();
    let mut used_keys: HashSet<String> = HashSet::new();
    for ext in &info.extensions {
        if ext.bundled {
            out.plain.push(ext.clone());
            continue;
        }
        let group = unique(title_of(ext), &used_groups);
        let mut fields: Vec<Field> = Vec::new();
        for flag in &ext.flags {
            if used_flags.insert(flag.name.clone()) {
                fields.push(flag_field(flag, &group));
            }
        }
        if let Some(settings) = &ext.settings
            && used_keys.insert(settings.key.clone())
        {
            for mut field in build_fields(&settings.schema) {
                field.path.insert(0, settings.key.clone());
                field.group = group.clone();
                fields.push(field);
            }
        }
        if fields.is_empty() {
            out.plain.push(ext.clone());
            continue;
        }
        used_groups.insert(group.clone());
        out.cards.push(Card {
            group,
            note: note_of(ext),
        });
        out.fields.extend(fields);
    }
    out
}

// ---- packages ----

/// The `source` of a `packages` entry: the text, or the `source` of an object.
pub fn package_source(entry: &Value) -> Option<&str> {
    match entry {
        Value::String(s) => Some(s),
        Value::Object(o) => o.get("source").and_then(Value::as_str),
        _ => None,
    }
}

/// The `packages` list of the layer. A value that is not a list gives an empty list.
pub fn packages_of(layer: &Map<String, Value>) -> Vec<Value> {
    layer
        .get("packages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Put the list into the layer. An empty list removes the key.
pub fn set_packages(layer: &mut Map<String, Value>, list: &[Value]) {
    if list.is_empty() {
        layer.remove("packages");
    } else {
        layer.insert("packages".to_owned(), Value::Array(list.to_vec()));
    }
}

/// Add a source to the list. The text must be one line, not empty, not too long, and not in the
/// list yet.
pub fn add_package(list: &mut Vec<Value>, text: &str) -> Result<(), String> {
    let source = text.trim();
    if source.is_empty() {
        return Err("Write a package source first.".to_owned());
    }
    if source.len() > MAX_SOURCE {
        return Err(format!(
            "A package source has at most {MAX_SOURCE} characters."
        ));
    }
    if source.chars().any(char::is_control) {
        return Err("A package source is one line of text.".to_owned());
    }
    if list.iter().any(|e| package_source(e) == Some(source)) {
        return Err("This package is in the list already.".to_owned());
    }
    list.push(Value::String(source.to_owned()));
    Ok(())
}

/// Remove the entry at `index`. An index outside the list changes nothing.
pub fn remove_package(list: &mut Vec<Value>, index: usize) {
    if index < list.len() {
        list.remove(index);
    }
}

/// The state of a package in the discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageState {
    Installed(Option<String>),
    NotInstalled,
    /// The discovery has no entry with this source (it is new, or the path changed).
    Unknown,
}

impl PackageState {
    pub fn label(&self) -> String {
        match self {
            PackageState::Installed(Some(version)) => format!("Installed, version {version}"),
            PackageState::Installed(None) => "Installed".to_owned(),
            PackageState::NotInstalled => {
                "Not installed yet. Pi installs it at the next start.".to_owned()
            }
            PackageState::Unknown => "Not loaded yet. Start a new session to load it.".to_owned(),
        }
    }
}

/// The state of a package source.
pub fn package_state(packages: &[PackageInfo], source: &str) -> PackageState {
    match packages.iter().find(|p| p.source == source) {
        Some(p) if p.installed => PackageState::Installed(p.version.clone()),
        Some(_) => PackageState::NotInstalled,
        None => PackageState::Unknown,
    }
}

/// The packages of the discovery that the layer list does not hold: they come from another
/// layer. The page shows them read-only.
pub fn other_packages<'a>(info: &'a ExtensionsInfo, list: &[Value]) -> Vec<&'a PackageInfo> {
    info.packages
        .iter()
        .filter(|p| {
            !list
                .iter()
                .any(|e| package_source(e) == Some(p.source.as_str()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_protocol::{ExtensionItem, ExtensionSettings};
    use serde_json::json;

    fn ext(path: &str, source: &str) -> ExtensionInfo {
        ExtensionInfo {
            path: path.to_owned(),
            source: source.to_owned(),
            scope: "user".to_owned(),
            bundled: false,
            flags: Vec::new(),
            commands: Vec::new(),
            tools: Vec::new(),
            settings: None,
        }
    }

    fn flag(name: &str, kind: FlagKind) -> ExtensionFlag {
        ExtensionFlag {
            name: name.to_owned(),
            kind,
            default: None,
            description: None,
        }
    }

    #[test]
    fn titles_come_from_the_source() {
        let t = |path, source| title_of(&ext(path, source));
        assert_eq!(t("/x/index.ts", "npm:pi-plan@1.2.0"), "pi-plan");
        assert_eq!(t("/x/index.ts", "npm:@acme/pi-plan@1.2.0"), "@acme/pi-plan");
        assert_eq!(t("/x/index.ts", "npm:@acme/pi-plan"), "@acme/pi-plan");
        assert_eq!(
            t("/x/index.ts", "git:github.com/acme/pi-plan.git@v1"),
            "pi-plan"
        );
        assert_eq!(
            t("/x/index.ts", "/opt/ext/perry-options-example"),
            "perry-options-example"
        );
        assert_eq!(t("/ws/.agent/extensions/solo.ts", "local"), "solo.ts");
    }

    #[test]
    fn flags_and_settings_become_fields_in_one_group() {
        let mut a = ext("/a/index.ts", "npm:a@1");
        a.flags = vec![
            flag("plan", FlagKind::Boolean),
            flag("label", FlagKind::String),
        ];
        a.flags[0].default = Some(json!(false));
        a.commands = vec![ExtensionItem {
            name: "plan".into(),
            description: None,
        }];
        a.tools = vec![ExtensionItem {
            name: "write".into(),
            description: None,
        }];
        let mut b = ext("/b/index.ts", "/opt/b");
        b.settings = Some(ExtensionSettings {
            key: "bExt".into(),
            schema: json!({"type": "object", "properties": {
                "repeat": {"type": "integer", "minimum": 1},
                "style": {"enum": ["plain", "shout"]}}}),
        });
        let plain = ext("/c/index.ts", "npm:c@1");
        let mut bundled = ext("/perry/index.ts", "perry");
        bundled.bundled = true;
        let built = build(&ExtensionsInfo {
            extensions: vec![a, b, plain, bundled],
            ..ExtensionsInfo::default()
        });
        let keys: Vec<String> = built.fields.iter().map(Field::key).collect();
        assert_eq!(
            keys,
            [
                "perryExtensionFlags.plan",
                "perryExtensionFlags.label",
                "bExt.repeat",
                "bExt.style"
            ]
        );
        assert_eq!(built.fields[0].kind, FieldKind::Bool);
        assert_eq!(built.fields[0].default, Some(json!(false)));
        assert_eq!(built.fields[1].kind, FieldKind::Text);
        assert_eq!(built.fields[0].group, "a");
        assert_eq!(built.fields[2].group, "b");
        assert_eq!(
            built.cards,
            [
                Card {
                    group: "a".into(),
                    note: "npm:a@1 (user) · Commands: /plan · Tools: write".into()
                },
                Card {
                    group: "b".into(),
                    note: "/opt/b (user)".into()
                }
            ]
        );
        let plain: Vec<_> = built.plain.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(plain, ["/c/index.ts", "/perry/index.ts"]);
    }

    #[test]
    fn a_flag_that_two_extensions_register_has_one_field_and_groups_stay_unique() {
        let mut a = ext("/a/x.ts", "npm:same@1");
        a.flags = vec![flag("plan", FlagKind::Boolean)];
        let mut b = ext("/a/y.ts", "npm:same@1");
        b.flags = vec![
            flag("plan", FlagKind::Boolean),
            flag("more", FlagKind::Boolean),
        ];
        let built = build(&ExtensionsInfo {
            extensions: vec![a, b],
            ..ExtensionsInfo::default()
        });
        let keys: Vec<String> = built.fields.iter().map(Field::key).collect();
        assert_eq!(
            keys,
            ["perryExtensionFlags.plan", "perryExtensionFlags.more"]
        );
        let groups: Vec<_> = built.cards.iter().map(|c| c.group.as_str()).collect();
        assert_eq!(groups, ["same", "same (2)"]);
    }

    #[test]
    fn packages_add_remove_and_write_back() {
        let mut list = Vec::new();
        assert!(add_package(&mut list, "  npm:pi-plan@1  ").is_ok());
        assert!(add_package(&mut list, "/opt/local").is_ok());
        assert_eq!(list, [json!("npm:pi-plan@1"), json!("/opt/local")]);
        assert!(
            add_package(&mut list, "npm:pi-plan@1").is_err(),
            "no duplicate"
        );
        assert!(add_package(&mut list, "   ").is_err());
        assert!(add_package(&mut list, "a\nb").is_err());
        assert!(add_package(&mut list, &"x".repeat(600)).is_err());
        // An object entry counts by its source.
        list.push(json!({"source": "git:github.com/a/b", "extensions": ["x"]}));
        assert!(add_package(&mut list, "git:github.com/a/b").is_err());
        remove_package(&mut list, 9);
        remove_package(&mut list, 0);
        assert_eq!(list.len(), 2);
        let mut layer = Map::new();
        set_packages(&mut layer, &list);
        assert_eq!(packages_of(&layer), list);
        // The object entry stays as it is.
        assert_eq!(layer["packages"][1]["extensions"], json!(["x"]));
        set_packages(&mut layer, &[]);
        assert!(!layer.contains_key("packages"));
        assert!(packages_of(&json!({"packages": 3}).as_object().unwrap().clone()).is_empty());
    }

    #[test]
    fn package_state_and_other_layers() {
        let info = ExtensionsInfo {
            packages: vec![
                PackageInfo {
                    source: "npm:a@1".into(),
                    scope: "user".into(),
                    installed: true,
                    version: Some("1.0.0".into()),
                },
                PackageInfo {
                    source: "npm:b@1".into(),
                    scope: "user".into(),
                    installed: false,
                    version: None,
                },
                PackageInfo {
                    source: "npm:global@1".into(),
                    scope: "user".into(),
                    installed: true,
                    version: None,
                },
            ],
            ..ExtensionsInfo::default()
        };
        assert_eq!(
            package_state(&info.packages, "npm:a@1"),
            PackageState::Installed(Some("1.0.0".into()))
        );
        assert_eq!(
            package_state(&info.packages, "npm:b@1"),
            PackageState::NotInstalled
        );
        assert_eq!(
            package_state(&info.packages, "npm:new@1"),
            PackageState::Unknown
        );
        let mine = vec![json!("npm:a@1"), json!({"source": "npm:b@1"})];
        let other: Vec<_> = other_packages(&info, &mine)
            .iter()
            .map(|p| p.source.as_str())
            .collect();
        assert_eq!(other, ["npm:global@1"]);
        assert!(PackageState::NotInstalled.label().contains("next start"));
    }
}
