//! The logic of the JSON Schema form (WI-058). It does not use GPUI, so unit tests run without a
//! window. The widget is `widgets/schema_form.rs`. WI-059 reuses both for extension settings.
//!
//! - [`build_fields`] turns a JSON Schema into a flat list of [`Field`] values. A field has one
//!   control kind ([`FieldKind`]). An object with `properties` gives one field for each property.
//! - [`FormState`] holds the file of one layer and the edits of the user. A change touches only
//!   its own path, so all other keys of the file stay as they are (also keys that the schema
//!   does not know).
//! - The parse helpers check what the user typed before it goes into the state.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The path of a key in the settings object, for example `["compaction", "enabled"]`.
pub type Path = Vec<String>;

/// The path as one text, for example `compaction.enabled`.
pub fn path_key(path: &[String]) -> String {
    path.join(".")
}

/// One option of a select.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: Value,
    pub label: String,
}

/// The control of a field.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// A switch.
    Bool,
    /// One of a fixed list (`enum`, or `anyOf` of `const`).
    Select(Vec<Choice>),
    /// A number field with optional limits.
    Number {
        integer: bool,
        min: Option<f64>,
        max: Option<f64>,
    },
    Text,
    /// A JSON editor with a parse check (a key that the schema does not know).
    Json,
    /// A value with parts: an object, a list, a map or a union. The form shows inputs for it.
    Tree(Node),
}

/// The shape of a value, made from a JSON Schema node (WI-070). The form draws inputs from it.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Bool,
    Select(Vec<Choice>),
    Number {
        integer: bool,
        min: Option<f64>,
        max: Option<f64>,
    },
    Text,
    /// An object with known keys.
    Object(Vec<Prop>),
    /// A list. One input for each item.
    Array(Box<Node>),
    /// An object with free keys and one schema for all values.
    Map(Box<Node>),
    /// One of several shapes. The value type chooses the variant.
    Union(Vec<Variant>),
    /// The form cannot show this schema. The text is the reason (for a tooltip).
    Json(String),
}

/// A known key of an object.
#[derive(Debug, Clone, PartialEq)]
pub struct Prop {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub node: Node,
}

/// One shape of a union.
#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub label: String,
    pub node: Node,
}

/// One row of the form.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub path: Path,
    pub title: String,
    pub description: Option<String>,
    pub default: Option<Value>,
    pub kind: FieldKind,
    /// The section of the form. The host sets it (for pi: the `perry.group` annotation).
    pub group: String,
    /// A short text that shows under the description. The host sets it.
    pub warning: Option<String>,
    /// The value is set by the host. The row is read-only. The host sets it.
    pub forced: Option<Value>,
}

impl Field {
    /// The key of the field as one text.
    pub fn key(&self) -> String {
        path_key(&self.path)
    }

    /// The first part of the path.
    pub fn top(&self) -> &str {
        self.path.first().map_or("", String::as_str)
    }
}

/// The deepest nesting of objects that gets its own fields. Deeper objects are JSON editors.
const MAX_DEPTH: usize = 3;

/// "defaultThinkingLevel" becomes "Default thinking level".
pub fn humanize(key: &str) -> String {
    let mut out = String::new();
    for (i, c) in key.chars().enumerate() {
        if c == '_' || c == '-' {
            out.push(' ');
        } else if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if i == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Follow `$ref` values that point into the same document (`#/$defs/Name`).
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let mut node = node;
    for _ in 0..8 {
        let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
            return node;
        };
        match reference
            .strip_prefix('#')
            .and_then(|pointer| root.pointer(pointer))
        {
            Some(target) => node = target,
            None => return node,
        }
    }
    node
}

fn choice(value: &Value) -> Choice {
    Choice {
        value: value.clone(),
        label: match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
    }
}

/// The deepest nesting of schema nodes that the form builds. A deeper node is a JSON editor.
const MAX_NODE_DEPTH: usize = 8;

/// The value schema of a map: free keys and one schema for all values. A pattern that matches
/// all keys (`^.*$`) counts like `additionalProperties`.
fn map_value(node: &Value) -> Option<&Value> {
    if let Some(schema @ Value::Object(_)) = node.get("additionalProperties") {
        return Some(schema);
    }
    let patterns = node.get("patternProperties")?.as_object()?;
    if patterns.len() == 1 {
        let (pattern, schema) = patterns.iter().next()?;
        if matches!(pattern.as_str(), "^.*$" | ".*" | "^.+$" | ".+") {
            return Some(schema);
        }
    }
    None
}

fn variant_label(node: &Node) -> String {
    match node {
        Node::Bool => "On or off".to_owned(),
        Node::Select(c) if c.len() == 1 => c[0].label.clone(),
        Node::Select(_) => "Choice".to_owned(),
        Node::Number { .. } => "Number".to_owned(),
        Node::Text => "Text".to_owned(),
        Node::Object(_) => "Object".to_owned(),
        Node::Array(_) => "List".to_owned(),
        Node::Map(_) => "Map".to_owned(),
        Node::Union(_) => "Other".to_owned(),
        Node::Json(_) => "JSON".to_owned(),
    }
}

/// The JSON types of the values that a node accepts.
fn value_classes(node: &Node) -> Vec<&'static str> {
    fn of(value: &Value) -> &'static str {
        match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
    match node {
        Node::Bool => vec!["boolean"],
        Node::Select(c) => c.iter().map(|c| of(&c.value)).collect(),
        Node::Number { .. } => vec!["number"],
        Node::Text => vec!["string"],
        Node::Object(_) | Node::Map(_) => vec!["object"],
        Node::Array(_) => vec!["array"],
        Node::Union(v) => v.iter().flat_map(|v| value_classes(&v.node)).collect(),
        Node::Json(_) => vec!["json"],
    }
}

/// The node for a schema node.
pub fn node_of(root: &Value, node: &Value) -> Node {
    node_at_depth(root, node, 0)
}

fn node_at_depth(root: &Value, node: &Value, depth: usize) -> Node {
    if depth > MAX_NODE_DEPTH {
        return Node::Json("The schema nests too deep for the form.".to_owned());
    }
    let node = resolve(root, node);
    if let Some(values) = node.get("enum").and_then(Value::as_array)
        && !values.is_empty()
    {
        return Node::Select(values.iter().map(choice).collect());
    }
    if let Some(value) = node.get("const") {
        return Node::Select(vec![choice(value)]);
    }
    if let Some(variants) = ["anyOf", "oneOf"]
        .into_iter()
        .find_map(|k| node.get(k).and_then(Value::as_array))
    {
        return union_node(root, variants, depth);
    }
    match node.get("type").and_then(Value::as_str) {
        Some("boolean") => Node::Bool,
        Some(t @ ("integer" | "number")) => Node::Number {
            integer: t == "integer",
            min: node.get("minimum").and_then(Value::as_f64),
            max: node.get("maximum").and_then(Value::as_f64),
        },
        Some("string") => Node::Text,
        Some("array") => match node.get("items") {
            Some(items) => Node::Array(Box::new(node_at_depth(root, items, depth + 1))),
            None => Node::Json("The list has no item schema.".to_owned()),
        },
        Some("object") => object_node(root, node, depth),
        _ => Node::Json("The schema has a shape that the form does not know.".to_owned()),
    }
}

fn object_node(root: &Value, node: &Value, depth: usize) -> Node {
    if let Some(props) = node.get("properties").and_then(Value::as_object)
        && !props.is_empty()
    {
        let props = props
            .iter()
            .filter(|(_, child)| {
                resolve(root, child)
                    .get("deprecated")
                    .and_then(Value::as_bool)
                    != Some(true)
            })
            .map(|(key, child)| Prop {
                key: key.clone(),
                title: humanize(key),
                description: resolve(root, child)
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                node: node_at_depth(root, child, depth + 1),
            })
            .collect();
        if map_value(node).is_some() {
            return Node::Json("The object has fixed keys and free keys.".to_owned());
        }
        return Node::Object(props);
    }
    match map_value(node) {
        Some(value) => Node::Map(Box::new(node_at_depth(root, value, depth + 1))),
        None => Node::Json("The object has free keys with no value schema.".to_owned()),
    }
}

fn union_node(root: &Value, variants: &[Value], depth: usize) -> Node {
    let nodes: Vec<Node> = variants
        .iter()
        .map(|v| node_at_depth(root, v, depth + 1))
        .collect();
    if nodes.is_empty() {
        return Node::Json("The schema has an empty list of choices.".to_owned());
    }
    // Constants join into one select. Their place is the place of the first constant.
    let mut out: Vec<Node> = Vec::new();
    let mut const_at: Option<usize> = None;
    for node in nodes {
        match (node, const_at) {
            (Node::Select(more), Some(at)) => {
                if let Node::Select(all) = &mut out[at] {
                    all.extend(more);
                }
            }
            (Node::Select(choices), None) => {
                const_at = Some(out.len());
                out.push(Node::Select(choices));
            }
            (other, _) => out.push(other),
        }
    }
    if out.len() == 1 {
        return out.remove(0);
    }
    // The type of a value must choose the variant. Two variants for the same type do not work.
    let classes: Vec<Vec<&str>> = out.iter().map(value_classes).collect();
    for (i, a) in classes.iter().enumerate() {
        if classes[i + 1..]
            .iter()
            .any(|b| a.iter().any(|c| b.contains(c)))
        {
            return Node::Json(
                "Two choices of the schema accept the same type of value.".to_owned(),
            );
        }
    }
    if out.iter().any(|n| matches!(n, Node::Json(_))) {
        return Node::Json(
            "A choice of the schema has a shape that the form does not know.".to_owned(),
        );
    }
    let mut seen: Vec<String> = Vec::new();
    Node::Union(
        out.into_iter()
            .map(|node| {
                let mut label = variant_label(&node);
                let mut n = 2;
                while seen.contains(&label) {
                    label = format!("{} {n}", variant_label(&node));
                    n += 1;
                }
                seen.push(label.clone());
                Variant { label, node }
            })
            .collect(),
    )
}

/// The control for a schema node.
pub fn kind_of(root: &Value, node: &Value) -> FieldKind {
    match node_of(root, node) {
        Node::Bool => FieldKind::Bool,
        Node::Select(choices) => FieldKind::Select(choices),
        Node::Number { integer, min, max } => FieldKind::Number { integer, min, max },
        Node::Text => FieldKind::Text,
        other => FieldKind::Tree(other),
    }
}

fn add_fields(
    root: &Value,
    node: &Value,
    path: &mut Path,
    parent_title: Option<&str>,
    out: &mut Vec<Field>,
) {
    let node = resolve(root, node);
    if node.get("deprecated").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let is_object = node.get("type").and_then(Value::as_str) == Some("object");
    if is_object
        && path.len() < MAX_DEPTH
        && let Some(props) = node.get("properties").and_then(Value::as_object)
        && !props.is_empty()
    {
        let title = path.last().map(|k| humanize(k)).unwrap_or_default();
        let title = match parent_title {
            Some(parent) => format!("{parent} · {title}"),
            None => title,
        };
        for (key, child) in props {
            path.push(key.clone());
            add_fields(root, child, path, Some(&title), out);
            path.pop();
        }
        return;
    }
    let own = path.last().map(|k| humanize(k)).unwrap_or_default();
    out.push(Field {
        path: path.clone(),
        title: match parent_title {
            Some(parent) => format!("{parent} · {own}"),
            None => own,
        },
        description: node
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned),
        default: node.get("default").cloned(),
        kind: kind_of(root, node),
        group: String::new(),
        warning: None,
        forced: None,
    });
}

/// The fields of a schema, in the order of its `properties`. The key `$schema` has no field.
/// An object with `properties` has one field for each property (up to [`MAX_DEPTH`] levels).
pub fn build_fields(schema: &Value) -> Vec<Field> {
    let mut out = Vec::new();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return out;
    };
    for (key, node) in props {
        if key == "$schema" {
            continue;
        }
        let mut path = vec![key.clone()];
        add_fields(schema, node, &mut path, None, &mut out);
    }
    out
}

/// The field for a key that the schema does not know: a JSON editor.
pub fn other_field(key: &str, group: &str) -> Field {
    Field {
        path: vec![key.to_owned()],
        title: key.to_owned(),
        description: None,
        default: None,
        kind: FieldKind::Json,
        group: group.to_owned(),
        warning: None,
        forced: None,
    }
}

/// `true` if the field matches the search text (case does not matter). The text matches the
/// title, the key and the description.
pub fn matches(field: &Field, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty()
        || q.split_whitespace().all(|word| {
            field.title.to_lowercase().contains(word)
                || field.key().to_lowercase().contains(word)
                || field
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(word))
        })
}

/// The indexes of the fields that match, grouped. The groups of `order` come first in that
/// order. Other groups follow in the order of their first field. A group with no match is left
/// out.
pub fn grouped(fields: &[Field], query: &str, order: &[&str]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = order
        .iter()
        .map(|g| ((*g).to_owned(), Vec::new()))
        .collect();
    for (i, field) in fields.iter().enumerate() {
        if !matches(field, query) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| *g == field.group) {
            Some((_, items)) => items.push(i),
            None => groups.push((field.group.clone(), vec![i])),
        }
    }
    groups.retain(|(_, items)| !items.is_empty());
    groups
}

// ---- the state of the form ----

/// The value at a path.
pub fn get_in<'a>(map: &'a Map<String, Value>, path: &[String]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    let value = map.get(first)?;
    if rest.is_empty() {
        Some(value)
    } else {
        get_in(value.as_object()?, rest)
    }
}

fn set_in(map: &mut Map<String, Value>, path: &[String], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert(first.clone(), value);
        return;
    }
    let child = map
        .entry(first.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    if let Some(child) = child.as_object_mut() {
        set_in(child, rest, value);
    }
}

/// Remove the value. A parent object that has no key left goes too.
fn remove_in(map: &mut Map<String, Value>, path: &[String]) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.remove(first);
        return;
    }
    if let Some(child) = map.get_mut(first).and_then(Value::as_object_mut) {
        remove_in(child, rest);
        if child.is_empty() {
            map.remove(first);
        }
    }
}

/// The text of a settings file: plain JSON, two-space indents, sorted top-level keys, a final
/// newline. It is the format that pi writes.
pub fn serialize(settings: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = settings.keys().collect();
    keys.sort();
    let mut sorted = Map::new();
    for key in keys {
        sorted.insert(key.clone(), settings[key].clone());
    }
    let mut text =
        serde_json::to_string_pretty(&Value::Object(sorted)).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

/// Read the text of a layer file. An empty file is an empty object.
pub fn parse_layer(text: &str) -> Result<Map<String, Value>, String> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("The file is not a JSON object.".to_owned()),
        Err(e) => Err(format!("The file is not valid JSON: {e}")),
    }
}

/// The file of one layer and the edits of the user.
///
/// The edits are the source of truth for the changes. [`FormState::rebase`] puts them on a new
/// version of the file after a conflict.
#[derive(Debug, Clone, Default)]
pub struct FormState {
    original: Map<String, Value>,
    /// `Some(value)` sets the path. `None` removes it.
    edits: BTreeMap<Path, Option<Value>>,
    current: Map<String, Value>,
}

impl FormState {
    pub fn new(original: Map<String, Value>) -> Self {
        Self {
            current: original.clone(),
            original,
            edits: BTreeMap::new(),
        }
    }

    fn rebuild(&mut self) {
        self.current = self.original.clone();
        for (path, edit) in &self.edits {
            match edit {
                Some(value) => set_in(&mut self.current, path, value.clone()),
                None => remove_in(&mut self.current, path),
            }
        }
    }

    /// The value in this layer now (with the edits).
    pub fn get(&self, path: &[String]) -> Option<&Value> {
        get_in(&self.current, path)
    }

    /// The file with the edits.
    pub fn settings(&self) -> &Map<String, Value> {
        &self.current
    }

    /// The file as it was loaded.
    pub fn original(&self) -> &Map<String, Value> {
        &self.original
    }

    /// Set a value in this layer.
    pub fn set(&mut self, path: &[String], value: Value) {
        self.edits.retain(|p, _| !p.starts_with(path));
        self.edits.insert(path.to_vec(), Some(value));
        self.rebuild();
    }

    /// Remove the key from this layer ("Reset").
    pub fn reset(&mut self, path: &[String]) {
        self.edits.retain(|p, _| !p.starts_with(path));
        self.edits.insert(path.to_vec(), None);
        self.rebuild();
    }

    /// `true` if the edits make the file different from the loaded one.
    pub fn is_dirty(&self) -> bool {
        self.current != self.original
    }

    /// Drop all edits.
    pub fn discard(&mut self) {
        self.edits.clear();
        self.rebuild();
    }

    /// Use a new version of the file. The edits stay and apply on top of it.
    pub fn rebase(&mut self, original: Map<String, Value>) {
        self.original = original;
        self.rebuild();
    }

    /// The file was saved as `saved`. The edits that it holds are done and go away. An edit that
    /// the saved file does not hold (the user made it during the save) stays.
    pub fn commit(&mut self, saved: Map<String, Value>) {
        self.edits.retain(|path, edit| match edit {
            Some(value) => get_in(&saved, path) != Some(value),
            None => get_in(&saved, path).is_some(),
        });
        self.original = saved;
        self.rebuild();
    }

    /// The text to save.
    pub fn to_text(&self) -> String {
        serialize(&self.current)
    }

    /// The top-level keys of the file that the schema does not know.
    pub fn unknown_keys(&self, schema: &Value) -> Vec<String> {
        let props = schema.get("properties").and_then(Value::as_object);
        self.current
            .keys()
            .filter(|k| props.is_none_or(|p| !p.contains_key(*k)))
            .cloned()
            .collect()
    }
}

// ---- the parts of a value (WI-070) ----

/// One step into a value: a key of an object or an index of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Idx(usize),
}

impl Seg {
    pub fn key(key: &str) -> Self {
        Seg::Key(key.to_owned())
    }
}

/// The path as a JSON Pointer: `""`, `"/0"`, `"/source"`. `~` and `/` in keys are escaped.
/// The form uses it in the keys of its inputs.
pub fn pointer(path: &[Seg]) -> String {
    let mut out = String::new();
    for seg in path {
        out.push('/');
        match seg {
            Seg::Key(k) => out.push_str(&k.replace('~', "~0").replace('/', "~1")),
            Seg::Idx(i) => out.push_str(&i.to_string()),
        }
    }
    out
}

/// The value at a path inside a value.
pub fn value_at<'a>(value: &'a Value, path: &[Seg]) -> Option<&'a Value> {
    let Some((first, rest)) = path.split_first() else {
        return Some(value);
    };
    match first {
        Seg::Key(k) => value_at(value.as_object()?.get(k)?, rest),
        Seg::Idx(i) => value_at(value.as_array()?.get(*i)?, rest),
    }
}

/// The value of a new item: the least value that fits the node.
pub fn default_value(node: &Node) -> Value {
    match node {
        Node::Bool => Value::Bool(false),
        Node::Select(c) => c.first().map_or(Value::Null, |c| c.value.clone()),
        Node::Number { integer, min, .. } => match min {
            Some(min) if min.fract() == 0.0 => Value::from(*min as i64),
            Some(min) if !integer => {
                serde_json::Number::from_f64(*min).map_or(Value::from(0), Value::Number)
            }
            _ => Value::from(0),
        },
        Node::Text => Value::String(String::new()),
        Node::Object(_) | Node::Map(_) => Value::Object(Map::new()),
        Node::Array(_) => Value::Array(Vec::new()),
        Node::Union(v) => v.first().map_or(Value::Null, |v| default_value(&v.node)),
        Node::Json(_) => Value::Null,
    }
}

/// `true` if the value has the type that the node shows. A value that does not fit shows in a
/// JSON editor, so the user can see it and fix it.
pub fn fits(node: &Node, value: &Value) -> bool {
    match node {
        Node::Bool => value.is_boolean(),
        Node::Select(c) => c.iter().any(|c| &c.value == value),
        Node::Number { .. } => value.is_number(),
        Node::Text => value.is_string(),
        Node::Object(_) | Node::Map(_) => value.is_object(),
        Node::Array(_) => value.is_array(),
        Node::Union(v) => v.iter().any(|v| fits(&v.node, value)),
        Node::Json(_) => true,
    }
}

/// The index of the variant that shows a value.
pub fn variant_of(variants: &[Variant], value: &Value) -> Option<usize> {
    variants.iter().position(|v| fits(&v.node, value))
}

/// A change inside a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Put a value at the path.
    Set(Value),
    /// Remove the key or the item at the path.
    Remove,
    /// Add an item at the end of the list at the path.
    Push(Value),
    /// Add a key to the map at the path. A key that exists is an error.
    Insert(String, Value),
    /// Move the item at the path one place up (`-1`) or down (`1`).
    Shift(i32),
}

fn child_mut<'a>(value: &'a mut Value, seg: &Seg) -> Option<&'a mut Value> {
    match seg {
        Seg::Key(k) => {
            if !value.is_object() {
                *value = Value::Object(Map::new());
            }
            Some(
                value
                    .as_object_mut()?
                    .entry(k.clone())
                    .or_insert(Value::Null),
            )
        }
        Seg::Idx(i) => value.as_array_mut()?.get_mut(*i),
    }
}

/// Change the value at a path. Keys on the way that do not exist are made.
pub fn apply(root: &mut Value, path: &[Seg], edit: Edit) -> Result<(), String> {
    if let (Edit::Remove | Edit::Shift(_), Some((last, parent))) = (&edit, path.split_last()) {
        let mut cur = &mut *root;
        for seg in parent {
            cur = child_mut(cur, seg).ok_or("The path does not exist.")?;
        }
        return match (&edit, last) {
            (Edit::Remove, Seg::Key(k)) => {
                cur.as_object_mut().and_then(|o| o.remove(k));
                Ok(())
            }
            (Edit::Remove, Seg::Idx(i)) => {
                let items = cur.as_array_mut().ok_or("The value is not a list.")?;
                if *i < items.len() {
                    items.remove(*i);
                }
                Ok(())
            }
            (Edit::Shift(by), Seg::Idx(i)) => {
                let items = cur.as_array_mut().ok_or("The value is not a list.")?;
                let to = *i as i64 + i64::from(*by);
                if *i < items.len() && to >= 0 && (to as usize) < items.len() {
                    items.swap(*i, to as usize);
                }
                Ok(())
            }
            _ => Err("This change does not fit the path.".to_owned()),
        };
    }
    let mut cur = &mut *root;
    for seg in path {
        cur = child_mut(cur, seg).ok_or("The path does not exist.")?;
    }
    match edit {
        Edit::Set(value) => *cur = value,
        Edit::Push(value) => {
            if !cur.is_array() {
                *cur = Value::Array(Vec::new());
            }
            cur.as_array_mut()
                .ok_or("The value is not a list.")?
                .push(value);
        }
        Edit::Insert(key, value) => {
            if !cur.is_object() {
                *cur = Value::Object(Map::new());
            }
            let map = cur.as_object_mut().ok_or("The value is not a map.")?;
            if map.contains_key(&key) {
                return Err("This key exists already.".to_owned());
            }
            map.insert(key, value);
        }
        Edit::Remove | Edit::Shift(_) => return Err("The change needs a parent.".to_owned()),
    }
    Ok(())
}

/// The text that the input of a node shows for a value.
pub fn leaf_text(node: &Node, value: &Value) -> String {
    match (node, value) {
        (Node::Json(_), v) => serde_json::to_string_pretty(v).unwrap_or_default(),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

/// Check the text of an input of a node. `None` means that the key has no value (an empty text
/// in an object).
pub fn parse_leaf(node: &Node, text: &str, in_object: bool) -> Result<Option<Value>, String> {
    let empty = text.trim().is_empty();
    match node {
        Node::Text if empty && in_object => Ok(None),
        Node::Text => Ok(Some(Value::String(text.to_owned()))),
        Node::Number { .. } if empty && in_object => Ok(None),
        Node::Number { integer, min, max } => parse_number(text, *integer, *min, *max).map(Some),
        _ => parse_json(text).map(Some),
    }
}

// ---- what the user types ----

fn show_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

/// Check the text of a number field.
pub fn parse_number(
    text: &str,
    integer: bool,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<Value, String> {
    let text = text.trim();
    let number: f64 = text
        .parse()
        .map_err(|_| "Enter a number.".to_owned())
        .and_then(|n: f64| {
            if n.is_finite() {
                Ok(n)
            } else {
                Err("Enter a number.".to_owned())
            }
        })?;
    if integer && number.fract() != 0.0 {
        return Err("Enter a whole number.".to_owned());
    }
    if let Some(min) = min
        && number < min
    {
        return Err(format!("The value must be at least {}.", show_number(min)));
    }
    if let Some(max) = max
        && number > max
    {
        return Err(format!("The value must be at most {}.", show_number(max)));
    }
    if number.fract() == 0.0 && number.abs() < 9.0e15 {
        Ok(Value::from(number as i64))
    } else {
        serde_json::Number::from_f64(number)
            .map(Value::Number)
            .ok_or_else(|| "Enter a number.".to_owned())
    }
}

/// The items of a list as one text, one on each line (a note under a row).
pub fn list_text(value: &Value) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|i| match i {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Check the text of a JSON editor.
pub fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("This is not valid JSON: {e}"))
}

/// The text that the control of a field shows for a value.
pub fn value_text(kind: &FieldKind, value: &Value) -> String {
    match (kind, value) {
        (FieldKind::Json | FieldKind::Tree(_), v) => {
            serde_json::to_string_pretty(v).unwrap_or_default()
        }
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

/// A short text for a value, for the line "Default: …".
pub fn brief(value: &Value) -> String {
    match value {
        Value::String(s) if s.is_empty() => "\"\"".to_owned(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Where the shown value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// This layer sets the key.
    Here,
    /// A layer below sets the key (for a workspace: the Instance layer).
    Inherited,
    /// No layer sets it. The default of pi applies.
    Default,
}

pub fn source(here: bool, inherited: bool) -> Source {
    if here {
        Source::Here
    } else if inherited {
        Source::Inherited
    } else {
        Source::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "$schema": {"type": "string"},
                "name": {"type": "string", "description": "A name."},
                "level": {"$ref": "#/$defs/Level"},
                "mode": {"anyOf": [
                    {"type": "string", "const": "a"},
                    {"type": "string", "const": "b"}], "default": "a"},
                "flag": {"type": "boolean", "default": true},
                "count": {"type": "integer", "minimum": 0, "maximum": 10},
                "ratio": {"type": "number"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "mixed": {"anyOf": [{"type": "number", "minimum": 0},
                    {"type": "string", "const": "disabled"}]},
                "blob": {"type": "object", "patternProperties": {"^.*$": {"type": "string"}}},
                "old": {"type": "boolean", "deprecated": true},
                "retry": {"type": "object", "properties": {
                    "enabled": {"type": "boolean"},
                    "maxRetries": {"type": "number", "default": 3}}}
            },
            "$defs": {"Level": {"enum": ["low", "high"]}}
        })
    }

    fn by_key(fields: &[Field], key: &str) -> Field {
        fields.iter().find(|f| f.key() == key).unwrap().clone()
    }

    #[test]
    fn the_schema_maps_to_controls() {
        let fields = build_fields(&schema());
        assert!(
            fields
                .iter()
                .all(|f| f.top() != "$schema" && f.top() != "old")
        );
        assert_eq!(by_key(&fields, "name").kind, FieldKind::Text);
        assert_eq!(
            by_key(&fields, "name").description.as_deref(),
            Some("A name.")
        );
        assert_eq!(by_key(&fields, "flag").kind, FieldKind::Bool);
        assert_eq!(by_key(&fields, "flag").default, Some(json!(true)));
        assert_eq!(
            by_key(&fields, "tags").kind,
            FieldKind::Tree(Node::Array(Box::new(Node::Text)))
        );
        assert_eq!(
            by_key(&fields, "blob").kind,
            FieldKind::Tree(Node::Map(Box::new(Node::Text)))
        );
        // A number or a constant string is a union: a type select and then the input.
        let FieldKind::Tree(Node::Union(variants)) = by_key(&fields, "mixed").kind else {
            panic!("not a union");
        };
        assert_eq!(
            variants
                .iter()
                .map(|v| v.label.as_str())
                .collect::<Vec<_>>(),
            ["Number", "disabled"]
        );
        assert_eq!(
            by_key(&fields, "count").kind,
            FieldKind::Number {
                integer: true,
                min: Some(0.),
                max: Some(10.)
            }
        );
        assert_eq!(
            by_key(&fields, "ratio").kind,
            FieldKind::Number {
                integer: false,
                min: None,
                max: None
            }
        );
    }

    #[test]
    fn a_const_anyof_and_an_enum_ref_make_selects() {
        let fields = build_fields(&schema());
        let labels = |key: &str| match by_key(&fields, key).kind {
            FieldKind::Select(c) => c.into_iter().map(|c| c.label).collect::<Vec<_>>(),
            other => panic!("not a select: {other:?}"),
        };
        assert_eq!(labels("mode"), ["a", "b"]);
        assert_eq!(labels("level"), ["low", "high"]);
    }

    #[test]
    fn an_object_with_properties_gives_one_field_for_each_property() {
        let fields = build_fields(&schema());
        let enabled = by_key(&fields, "retry.enabled");
        assert_eq!(enabled.path, ["retry", "enabled"]);
        assert_eq!(enabled.title, "Retry · Enabled");
        assert_eq!(by_key(&fields, "retry.maxRetries").default, Some(json!(3)));
        assert!(fields.iter().all(|f| f.key() != "retry"));
    }

    #[test]
    fn the_real_pi_schema_gives_fields() {
        let real: Value =
            serde_json::from_str(include_str!("../../../fixture/pi-settings.schema.json")).unwrap();
        let fields = build_fields(&real);
        assert!(fields.len() > 60, "{} fields", fields.len());
        let thinking = by_key(&fields, "defaultThinkingLevel");
        assert!(matches!(&thinking.kind, FieldKind::Select(c) if c.len() == 7));
        let transport = by_key(&fields, "transport");
        assert!(matches!(&transport.kind, FieldKind::Select(c) if c.len() == 4));
        assert_eq!(
            by_key(&fields, "compaction.reserveTokens").kind,
            FieldKind::Number {
                integer: true,
                min: Some(0.),
                max: Some(9007199254740991.)
            }
        );
        assert_eq!(
            by_key(&fields, "extensions").kind,
            FieldKind::Tree(Node::Array(Box::new(Node::Text)))
        );
    }

    /// The keys of the real schema that were JSON text areas before WI-070 are inputs now.
    #[test]
    fn the_real_pi_schema_has_no_json_editor_left_for_the_old_json_keys() {
        let real: Value =
            serde_json::from_str(include_str!("../../../fixture/pi-settings.schema.json")).unwrap();
        let fields = build_fields(&real);
        let tree = |key: &str| match by_key(&fields, key).kind {
            FieldKind::Tree(node) => node,
            other => panic!("{key} is {other:?}"),
        };
        // packages: a list of text or an object with a source and lists.
        let Node::Array(item) = tree("packages") else {
            panic!("packages is not a list");
        };
        let Node::Union(variants) = *item else {
            panic!("an item is not a union");
        };
        assert_eq!(variants[0].node, Node::Text);
        let Node::Object(props) = &variants[1].node else {
            panic!("the second variant is not an object");
        };
        assert!(
            props
                .iter()
                .any(|p| p.key == "source" && p.node == Node::Text)
        );
        assert!(
            props
                .iter()
                .any(|p| p.key == "autoload" && p.node == Node::Bool)
        );
        assert!(
            props
                .iter()
                .any(|p| p.key == "extensions" && p.node == Node::Array(Box::new(Node::Text)))
        );
        // Maps with patternProperties.
        assert_eq!(
            tree("extensionChangelogVersions"),
            Node::Map(Box::new(Node::Text))
        );
        assert!(
            matches!(tree("modelThinkingLevels"), Node::Map(v) if matches!(*v, Node::Select(_)))
        );
        let Node::Map(value) = tree("compaction.modelOverrides") else {
            panic!("not a map");
        };
        assert!(matches!(*value, Node::Object(p) if p.len() == 2));
        // Unions of a number, a boolean and constants.
        for key in [
            "quietStartup",
            "httpIdleTimeoutMs",
            "websocketConnectTimeoutMs",
            "fullscreenWheelScrollLines",
            "terminal.hyperlinks",
            "terminal.trueColor",
            "skills",
        ] {
            assert!(matches!(tree(key), Node::Union(_)), "{key}");
        }
        // No field of the real schema is a JSON editor.
        for f in &fields {
            assert!(
                !matches!(f.kind, FieldKind::Json | FieldKind::Tree(Node::Json(_))),
                "{} is a JSON editor",
                f.key()
            );
        }
    }

    #[test]
    fn search_matches_title_key_and_description() {
        let fields = build_fields(&schema());
        let hit = |q: &str| -> Vec<String> {
            fields
                .iter()
                .filter(|f| matches(f, q))
                .map(Field::key)
                .collect()
        };
        assert_eq!(hit("A NAME"), ["name"]);
        assert_eq!(hit("maxretries"), ["retry.maxRetries"]);
        assert_eq!(hit("retry enabled"), ["retry.enabled"]);
        assert!(hit("zzz").is_empty());
        assert_eq!(hit("  ").len(), fields.len());
    }

    #[test]
    fn groups_follow_the_order_and_leave_empty_groups_out() {
        let mut fields = build_fields(&schema());
        for f in &mut fields {
            f.group = if f.top() == "retry" { "Net" } else { "Model" }.to_owned();
        }
        let g = grouped(&fields, "", &["Net", "Missing", "Model"]);
        assert_eq!(
            g.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["Net", "Model"]
        );
        let g = grouped(&fields, "retry", &["Net", "Model"]);
        assert_eq!(g.len(), 1);
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn edits_keep_unknown_keys_and_siblings() {
        let mut state = FormState::new(obj(json!({
            "zeta": {"x": 1},
            "retry": {"enabled": true, "extra": 5},
            "apiKey": "<kept>"
        })));
        assert!(!state.is_dirty());
        state.set(&["retry".into(), "maxRetries".into()], json!(7));
        state.set(&["name".into()], json!("n"));
        assert!(state.is_dirty());
        let text = state.to_text();
        let out: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            out,
            json!({"zeta": {"x": 1}, "retry": {"enabled": true, "extra": 5, "maxRetries": 7},
                   "apiKey": "<kept>", "name": "n"})
        );
        assert!(text.ends_with("}\n"));
        // Top-level keys are sorted. Indents are two spaces.
        let keys: Vec<&str> = out
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(text.contains("\n  \"apiKey\""));
        assert_eq!(keys.len(), 4);
        assert!(text.find("apiKey").unwrap() < text.find("name").unwrap());
        assert!(text.find("name").unwrap() < text.find("retry").unwrap());
        assert!(text.find("retry").unwrap() < text.find("zeta").unwrap());
    }

    #[test]
    fn reset_removes_the_key_and_an_empty_parent() {
        let mut state = FormState::new(obj(json!({"retry": {"enabled": false}, "a": 1})));
        state.reset(&["retry".into(), "enabled".into()]);
        assert_eq!(state.settings(), &obj(json!({"a": 1})));
        // A key that was never set stays absent. A set after a reset brings it back.
        state.reset(&["nothing".into()]);
        state.set(&["retry".into(), "enabled".into()], json!(true));
        assert_eq!(
            state.get(&["retry".into(), "enabled".into()]),
            Some(&json!(true))
        );
        state.discard();
        assert!(!state.is_dirty());
        assert_eq!(state.settings(), state.original());
    }

    #[test]
    fn null_is_a_value_and_a_missing_key_is_not() {
        let mut state = FormState::new(obj(json!({"a": null})));
        assert_eq!(state.get(&["a".into()]), Some(&Value::Null));
        assert_eq!(state.get(&["b".into()]), None);
        state.set(&["b".into()], Value::Null);
        assert!(state.to_text().contains("\"b\": null"));
    }

    #[test]
    fn a_set_of_a_scalar_over_an_object_replaces_it() {
        let mut state = FormState::new(obj(json!({"a": {"b": 1}})));
        state.set(&["a".into(), "b".into(), "c".into()], json!(1));
        assert_eq!(state.settings(), &obj(json!({"a": {"b": {"c": 1}}})));
    }

    #[test]
    fn a_rebase_keeps_the_edits_on_a_new_file() {
        let mut state = FormState::new(obj(json!({"a": 1})));
        state.set(&["b".into()], json!(2));
        state.rebase(obj(json!({"a": 1, "c": 3})));
        assert_eq!(state.settings(), &obj(json!({"a": 1, "b": 2, "c": 3})));
        assert!(state.is_dirty());
    }

    #[test]
    fn a_commit_drops_the_saved_edits_so_a_later_rebase_does_not_bring_them_back() {
        let mut state = FormState::new(obj(json!({"a": 1})));
        state.set(&["b".into()], json!(2));
        state.reset(&["a".into()]);
        let saved = obj(json!({"b": 2}));
        state.commit(saved.clone());
        assert!(!state.is_dirty());
        // Another user sets `b` to 9. The rebase keeps no old edit.
        state.rebase(obj(json!({"b": 9})));
        assert_eq!(state.settings(), &obj(json!({"b": 9})));
        // An edit that the saved file does not hold stays.
        let mut state = FormState::new(Map::new());
        state.set(&["b".into()], json!(3));
        state.commit(obj(json!({"b": 2})));
        assert!(state.is_dirty());
        assert_eq!(state.get(&["b".into()]), Some(&json!(3)));
    }

    #[test]
    fn unknown_keys_are_the_keys_without_a_property() {
        let state = FormState::new(obj(json!({"name": "x", "mystery": 1, "$schema": "s"})));
        assert_eq!(state.unknown_keys(&schema()), ["mystery"]);
    }

    #[test]
    fn layer_text_is_checked() {
        assert!(parse_layer("").unwrap().is_empty());
        assert_eq!(parse_layer("{\"a\":1}").unwrap().len(), 1);
        assert!(parse_layer("[1]").is_err());
        assert!(parse_layer("{ nope").is_err());
    }

    #[test]
    fn numbers_are_checked_against_the_limits() {
        assert_eq!(parse_number(" 5 ", true, Some(0.), Some(10.)), Ok(json!(5)));
        assert_eq!(parse_number("2.5", false, None, None), Ok(json!(2.5)));
        assert_eq!(parse_number("3.0", false, None, None), Ok(json!(3)));
        assert!(parse_number("2.5", true, None, None).is_err());
        assert!(
            parse_number("-1", true, Some(0.), None)
                .unwrap_err()
                .contains("at least 0")
        );
        assert!(
            parse_number("11", true, None, Some(10.))
                .unwrap_err()
                .contains("at most 10")
        );
        assert!(parse_number("abc", false, None, None).is_err());
        assert!(parse_number("NaN", false, None, None).is_err());
        assert!(parse_number("", false, None, None).is_err());
    }

    #[test]
    fn lists_and_json_round_trip() {
        assert_eq!(list_text(&json!(["a", "b"])), "a\nb");
        assert!(
            parse_json("{")
                .unwrap_err()
                .starts_with("This is not valid JSON")
        );
        assert_eq!(parse_json("[1]"), Ok(json!([1])));
    }

    #[test]
    fn the_source_prefers_this_layer() {
        assert_eq!(source(true, true), Source::Here);
        assert_eq!(source(false, true), Source::Inherited);
        assert_eq!(source(false, false), Source::Default);
    }

    #[test]
    fn a_schema_that_the_form_cannot_show_is_json_with_a_reason() {
        let schema = json!({"type": "object", "properties": {
            "free": {"type": "object"},
            "odd": {"type": "object", "patternProperties": {"^a": {"type": "string"}}},
            "deep": {"anyOf": [{"type": "string"}, {"type": "object"}]},
            "list": {"type": "array"}
        }});
        for key in ["free", "odd", "deep", "list"] {
            let fields = build_fields(&schema);
            let FieldKind::Tree(Node::Json(reason)) = by_key(&fields, key).kind else {
                panic!("{key} is not JSON");
            };
            assert!(!reason.is_empty());
        }
    }

    #[test]
    fn choices_for_the_same_type_of_value_and_mixed_objects_are_json() {
        let schema = json!({"type": "object", "properties": {
            "two": {"anyOf": [
                {"type": "object", "properties": {"a": {"type": "string"}}},
                {"type": "object", "properties": {"b": {"type": "string"}}}]},
            "textconst": {"anyOf": [{"type": "string"}, {"const": "auto"}]},
        }});
        let mixed = json!({"type": "object", "properties": {"a": {"type": "string"}},
                           "additionalProperties": {"type": "string"}});
        assert!(matches!(node_of(&schema, &mixed), Node::Json(_)));
        let fields = build_fields(&schema);
        for key in ["two", "textconst"] {
            assert!(
                matches!(by_key(&fields, key).kind, FieldKind::Tree(Node::Json(_))),
                "{key}"
            );
        }
    }

    #[test]
    fn a_ref_cycle_does_not_loop() {
        let schema = json!({"type": "object", "properties": {
            "a": {"$ref": "#/$defs/Tree"}},
            "$defs": {"Tree": {"type": "array", "items": {"$ref": "#/$defs/Tree"}}}});
        let fields = build_fields(&schema);
        assert!(matches!(
            by_key(&fields, "a").kind,
            FieldKind::Tree(Node::Array(_))
        ));
    }

    fn pkg_node() -> Node {
        let real: Value =
            serde_json::from_str(include_str!("../../../fixture/pi-settings.schema.json")).unwrap();
        match by_key(&build_fields(&real), "packages").kind {
            FieldKind::Tree(node) => node,
            _ => panic!(),
        }
    }

    #[test]
    fn items_are_added_removed_and_moved() {
        let mut v = json!({"keep": 1});
        let list = [Seg::key("list")];
        apply(&mut v, &list, Edit::Push(json!("a"))).unwrap();
        apply(&mut v, &list, Edit::Push(json!("b"))).unwrap();
        apply(&mut v, &list, Edit::Push(json!("c"))).unwrap();
        assert_eq!(v, json!({"keep": 1, "list": ["a", "b", "c"]}));
        apply(&mut v, &[Seg::key("list"), Seg::Idx(2)], Edit::Shift(-1)).unwrap();
        assert_eq!(v["list"], json!(["a", "c", "b"]));
        // The ends stay.
        apply(&mut v, &[Seg::key("list"), Seg::Idx(0)], Edit::Shift(-1)).unwrap();
        apply(&mut v, &[Seg::key("list"), Seg::Idx(2)], Edit::Shift(1)).unwrap();
        assert_eq!(v["list"], json!(["a", "c", "b"]));
        apply(&mut v, &[Seg::key("list"), Seg::Idx(1)], Edit::Remove).unwrap();
        assert_eq!(v["list"], json!(["a", "b"]));
        apply(
            &mut v,
            &[Seg::key("list"), Seg::Idx(0)],
            Edit::Set(json!("z")),
        )
        .unwrap();
        assert_eq!(v["list"], json!(["z", "b"]));
        // The last item goes: the list stays as an empty list.
        apply(&mut v, &[Seg::key("list"), Seg::Idx(0)], Edit::Remove).unwrap();
        apply(&mut v, &[Seg::key("list"), Seg::Idx(0)], Edit::Remove).unwrap();
        assert_eq!(v["list"], json!([]));
    }

    #[test]
    fn nested_objects_and_maps_change_by_path() {
        let mut v = Value::Null;
        // A key on the way is made.
        apply(&mut v, &[Seg::key("a"), Seg::key("b")], Edit::Set(json!(1))).unwrap();
        assert_eq!(v, json!({"a": {"b": 1}}));
        apply(
            &mut v,
            &[Seg::key("m")],
            Edit::Insert("k".into(), json!("x")),
        )
        .unwrap();
        assert_eq!(v["m"], json!({"k": "x"}));
        assert!(
            apply(
                &mut v,
                &[Seg::key("m")],
                Edit::Insert("k".into(), json!("y"))
            )
            .unwrap_err()
            .contains("exists")
        );
        apply(&mut v, &[Seg::key("m"), Seg::key("k")], Edit::Remove).unwrap();
        assert_eq!(v["m"], json!({}));
        // A path through a list that is too short is an error.
        assert!(apply(&mut v, &[Seg::key("l"), Seg::Idx(3)], Edit::Set(json!(1))).is_err());
        // Keys with a slash are escaped in a pointer.
        assert_eq!(pointer(&[Seg::key("a/b~c"), Seg::Idx(2)]), "/a~1b~0c/2");
        assert_eq!(
            value_at(&v, &[Seg::key("a"), Seg::key("b")]),
            Some(&json!(1))
        );
    }

    #[test]
    fn new_items_have_a_value_that_fits_and_the_variant_follows_the_value() {
        let node = pkg_node();
        let Node::Array(item) = &node else { panic!() };
        let Node::Union(variants) = item.as_ref() else {
            panic!()
        };
        assert_eq!(default_value(item), json!(""));
        assert_eq!(variant_of(variants, &json!("npm:x")), Some(0));
        assert_eq!(variant_of(variants, &json!({"source": "npm:x"})), Some(1));
        assert_eq!(variant_of(variants, &json!(3)), None);
        assert_eq!(default_value(&variants[1].node), json!({}));
        assert_eq!(
            default_value(&Node::Number {
                integer: true,
                min: Some(2.),
                max: None
            }),
            json!(2)
        );
        assert!(fits(&Node::Select(vec![choice(&json!("a"))]), &json!("a")));
        assert!(!fits(&Node::Select(vec![choice(&json!("a"))]), &json!("b")));
    }

    #[test]
    fn a_packages_list_round_trips_through_the_form_state() {
        let node = pkg_node();
        let mut state = FormState::new(obj(json!({"theme": "dark", "other": [1]})));
        let path = vec!["packages".to_owned()];
        let mut value = Value::Null;
        // Add a string, add an object, fill the object, move it up, remove the string.
        apply(&mut value, &[], Edit::Push(default_value(&Node::Text))).unwrap();
        apply(&mut value, &[Seg::Idx(0)], Edit::Set(json!("npm:a"))).unwrap();
        let Node::Array(item) = &node else { panic!() };
        let Node::Union(variants) = item.as_ref() else {
            panic!()
        };
        apply(
            &mut value,
            &[],
            Edit::Push(default_value(&variants[1].node)),
        )
        .unwrap();
        apply(
            &mut value,
            &[Seg::Idx(1), Seg::key("source")],
            Edit::Set(json!("git:x")),
        )
        .unwrap();
        apply(
            &mut value,
            &[Seg::Idx(1), Seg::key("extensions")],
            Edit::Push(json!("./e.ts")),
        )
        .unwrap();
        apply(&mut value, &[Seg::Idx(1)], Edit::Shift(-1)).unwrap();
        state.set(&path, value);
        let out: Value = serde_json::from_str(&state.to_text()).unwrap();
        assert_eq!(
            out,
            json!({"theme": "dark", "other": [1],
                   "packages": [{"source": "git:x", "extensions": ["./e.ts"]}, "npm:a"]})
        );
        let mut value = state.get(&path).cloned().unwrap();
        apply(&mut value, &[Seg::Idx(1)], Edit::Remove).unwrap();
        state.set(&path, value);
        assert_eq!(
            state.get(&path),
            Some(&json!([{"source": "git:x", "extensions": ["./e.ts"]}]))
        );
    }

    #[test]
    fn an_extension_schema_gives_inputs_for_nested_values() {
        let schema = json!({"type": "object", "properties": {
            "endpoints": {"type": "array", "items": {"type": "object", "properties": {
                "url": {"type": "string", "description": "The URL."},
                "retries": {"type": "integer", "minimum": 0},
                "tags": {"type": "array", "items": {"type": "string"}}}}},
            "headers": {"type": "object", "additionalProperties": {"type": "string"}}
        }});
        let fields = build_fields(&schema);
        let FieldKind::Tree(Node::Array(item)) = by_key(&fields, "endpoints").kind else {
            panic!()
        };
        let Node::Object(props) = *item else { panic!() };
        assert_eq!(props.len(), 3);
        assert_eq!(props[0].title, "Url");
        assert_eq!(props[0].description.as_deref(), Some("The URL."));
        assert_eq!(
            by_key(&fields, "headers").kind,
            FieldKind::Tree(Node::Map(Box::new(Node::Text)))
        );
    }

    #[test]
    fn the_text_of_an_input_is_checked_by_its_node() {
        assert_eq!(parse_leaf(&Node::Text, "", false), Ok(Some(json!(""))));
        assert_eq!(parse_leaf(&Node::Text, " ", true), Ok(None));
        let num = Node::Number {
            integer: true,
            min: Some(0.),
            max: None,
        };
        assert_eq!(parse_leaf(&num, "4", false), Ok(Some(json!(4))));
        assert!(parse_leaf(&num, "", false).is_err());
        assert_eq!(parse_leaf(&num, "", true), Ok(None));
        assert!(parse_leaf(&Node::Json(String::new()), "[1,", false).is_err());
        assert_eq!(leaf_text(&num, &json!(4)), "4");
    }
}
