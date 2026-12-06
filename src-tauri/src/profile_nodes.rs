use crate::settings::{credential_id, AppConfig, CredentialStore};
use serde_json::{json, Value};
use std::{path::Path, sync::Mutex};

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node[key].as_str().unwrap_or("")
}

pub(crate) fn previous_node(
    nodes: &[Value],
    name: &str,
    editing: Option<&str>,
) -> Result<Option<Value>, String> {
    let find = |key: &str| nodes.iter().find(|node| text(node, "name") == key);
    let target = find(name);
    if let Some(original) = editing {
        if target.is_some() && original != name {
            return Err(format!("名称“{name}”已存在，请使用其他名称"));
        }
        if original.is_empty() {
            return Ok(None);
        }
        return find(original)
            .cloned()
            .map(Some)
            .ok_or_else(|| "原节点已被删除或改名，请重新选择".into());
    }
    Ok(target.cloned())
}

fn replace(nodes: &mut Vec<Value>, previous: Option<&Value>, saved: Value) {
    if let Some(index) = previous.and_then(|old| {
        nodes
            .iter()
            .position(|node| text(node, "name") == text(old, "name"))
    }) {
        nodes[index] = saved;
    } else {
        nodes.push(saved);
    }
}

pub(crate) fn credential_key(node: &Value, name_override: Option<String>) -> String {
    if let Some(id) = node["credentialId"].as_str().filter(|s| !s.is_empty()) {
        return id.to_owned();
    }
    let mut identity = node.clone();
    if let Some(name) = name_override {
        identity["name"] = json!(name);
    }
    credential_id(&identity)
}

#[derive(Default)]
pub(crate) struct PasswordChanges {
    pub(crate) additions: Vec<(String, String)>,
    pub(crate) removals: Vec<String>,
}

impl PasswordChanges {
    pub(crate) fn forget(&mut self, old: Option<&Value>, name_override: Option<String>) {
        if let Some(node) = old.filter(|node| node["hasPassword"] == true) {
            self.removals.push(credential_key(node, name_override));
        }
    }

    pub(crate) fn configure(
        &mut self,
        saved: &mut Value,
        input: &Value,
        old: Option<&Value>,
        old_name: Option<String>,
        enabled: bool,
    ) {
        let remember =
            enabled && text(saved, "auth") == "password" && saved["rememberPassword"] == true;
        let old_key = old
            .filter(|node| node["hasPassword"] == true)
            .map(|node| credential_key(node, old_name));
        let entered = text(input, "password");
        let id = if remember && !entered.is_empty() {
            // Imported profiles may still use deterministic keys derived from an old name.
            let id = uuid::Uuid::new_v4().to_string();
            self.additions.push((id.clone(), entered.to_owned()));
            Some(id)
        } else if remember
            && old.is_some_and(|node| {
                let mut renamed = node.clone();
                renamed["name"] = saved["name"].clone();
                node["hasPassword"] == true && credential_id(&renamed) == credential_id(saved)
            })
        {
            old_key.clone()
        } else {
            None
        };
        if old_key != id {
            self.removals.extend(old_key);
        }
        saved["hasPassword"] = json!(id.is_some());
        if let Some(id) = id {
            saved["credentialId"] = json!(id);
        }
    }
}

pub(crate) async fn save_node(
    config: &Mutex<AppConfig>,
    path: &Path,
    credentials: &CredentialStore,
    passwords: PasswordChanges,
    jump: bool,
    previous: Option<&Value>,
    saved: Value,
) -> Result<Vec<Value>, String> {
    let name = text(&saved, "name").to_owned();
    credentials
        .commit_node_changes(config, path, passwords, |next| {
            let nodes = if jump {
                if let Some(old) = previous {
                    let old_name = text(old, "name");
                    for profile in &mut next.profiles {
                        if text(profile, "jumpName") == old_name {
                            profile["jumpName"] = json!(name);
                            if profile["jump"].is_object() {
                                profile["jump"]["name"] = json!(name);
                            }
                        }
                    }
                }
                next.last_jump_name = name;
                &mut next.jump_profiles
            } else {
                next.last_profile_name = name;
                &mut next.profiles
            };
            replace(nodes, previous, saved);
            nodes.clone()
        })
        .await
}
