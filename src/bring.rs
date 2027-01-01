//! Taking over the users and API keys of the first machine, when its admin asks for that. Passwords
//! and keys come as hashes, which halOS and Nexus make the same way, so they keep working. Nothing
//! on the machine changes.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{Admin, MOST_KEYS, MOST_USERS, Someone, only_dots};
use crate::store::{Key, Role, User, lock, now, random_hex};
use crate::{Answer, App, Fail, Shared, machines, refuse};

/// The list that was last shown, by the name it was given. What is copied is read from here: a
/// machine asked a second time could answer with something else than the admin ticked.
#[derive(Default)]
pub struct Shown(Mutex<Option<(String, String, Theirs)>>);

#[derive(Deserialize)]
struct Theirs {
    users: Vec<TheirUser>,
    keys: Vec<TheirKey>,
}

#[derive(Deserialize)]
struct TheirUser {
    name: String,
    admin: bool,
    // Left out for one who needs a second step to sign in.
    #[serde(default)]
    salt: String,
    #[serde(default)]
    hash: String,
    second_step: bool,
    limited: bool,
}

#[derive(Deserialize)]
struct TheirKey {
    id: String,
    name: String,
    owner: String,
    service: bool,
    scope: String,
    hint: String,
    hash: String,
    created: u64,
    expires: Option<u64>,
    limited: bool,
}

/// halOS's own admin, which is nobody's account in Nexus.
const MACHINE_ADMIN: &str = "halos_admin";

/// Only of the first machine: the users of a second one could have the same names as other people.
async fn fetch(app: &App, id: &str) -> Answer<Theirs> {
    let first = app.store.read(|s| s.machines.first().cloned());
    let Some(m) = first.filter(|m| m.id == id) else {
        return refuse(
            StatusCode::CONFLICT,
            "Only the first machine you connect can hand over its users and keys.",
        );
    };
    let away = || {
        Fail(
            StatusCode::BAD_GATEWAY,
            "That machine doesn't answer.".into(),
        )
    };
    let r = machines::client(app, &m.id)?
        .get(format!("{}/link/accounts", machines::base(&m.address)))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| away())?;
    if !r.status().is_success() {
        return refuse(
            StatusCode::BAD_GATEWAY,
            "That machine doesn't hand over its users and keys. Update halOS on it.",
        );
    }
    let text = machines::small(r).await.map_err(|_| away())?;
    let theirs: Theirs = serde_json::from_slice(&text).map_err(|_| away())?;
    if !each_once(&theirs) {
        return refuse(
            StatusCode::BAD_GATEWAY,
            "That machine's list of users and keys is broken, so nothing is copied.",
        );
    }
    Ok(theirs)
}

/// A name or key that is there twice could be shown one way and copied another.
fn each_once(theirs: &Theirs) -> bool {
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    theirs.users.iter().all(|u| names.insert(u.name.as_str()))
        && theirs.keys.iter().all(|k| ids.insert(k.id.as_str()))
}

fn good_name(name: &str) -> bool {
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c);
    !name.is_empty()
        && name.len() <= 32
        && name.chars().all(fine)
        && !only_dots(name)
        && name != MACHINE_ADMIN
}

fn hex_of(text: &str, most: usize) -> bool {
    !text.is_empty() && text.len() <= most && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A machine's words, as far as they are kept and shown.
fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(60).collect()
}

/// Why this user can't come, if they can't.
fn not_the_user(u: &TheirUser) -> Option<&'static str> {
    if u.second_step {
        return Some("Signs in with a code or a passkey, which Nexus doesn't have yet.");
    }
    (!good_name(&u.name) || !hex_of(&u.salt, 128) || !hex_of(&u.hash, 128))
        .then_some("Nexus can't read this account.")
}

fn not_the_key(k: &TheirKey) -> Option<&'static str> {
    if k.scope == "metrics" {
        return Some("Only for metrics, which Nexus doesn't pass on.");
    }
    if k.expires.is_some_and(|t| t <= now()) {
        return Some("It has expired.");
    }
    (!hex_of(&k.hash, 64) || k.hash.len() != 64).then_some("Nexus can't read this key.")
}

/// Whose key it becomes, if not its owner's: halos_admin's and the apps' own go to the admin here.
fn to_me(k: &TheirKey) -> bool {
    k.service || k.owner == MACHINE_ADMIN
}

/// What could come, for the admin to choose. `pick` is whether it is ticked to begin with: not what
/// would lose a limit, make somebody an admin of every machine, or join an account that is here.
pub async fn look(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    let theirs = fetch(&app, &id).await?;
    let (here, known): (HashSet<String>, HashSet<String>) = app.store.read(|s| {
        (
            s.users.keys().cloned().collect(),
            s.keys.iter().map(|k| k.hash.clone()).collect(),
        )
    });
    let users: Vec<Value> = theirs
        .users
        .iter()
        .map(|u| {
            let no = not_the_user(u);
            let joins = here.contains(&u.name);
            json!({
                "name": short(&u.name), "admin": u.admin, "limited": u.limited,
                "here": joins, "no": no,
                "pick": no.is_none() && !joins && !u.admin && !u.limited,
            })
        })
        .collect();
    let keys: Vec<Value> = theirs
        .keys
        .iter()
        .filter(|k| !known.contains(&k.hash))
        .map(|k| {
            let no = not_the_key(k);
            json!({
                "id": k.id, "name": short(&k.name), "owner": short(&k.owner), "mine": to_me(k),
                "limited": k.limited, "no": no, "pick": no.is_none() && !k.limited,
            })
        })
        .collect();
    let list = random_hex(8)?;
    *lock(&app.shown.0) = Some((list.clone(), id, theirs));
    Ok(Json(json!({ "list": list, "users": users, "keys": keys })))
}

#[derive(Deserialize)]
pub struct Chosen {
    list: String,
    users: Vec<String>,
    keys: Vec<String>,
}

pub async fn take(
    State(app): State<Shared>,
    me: Someone,
    _: Admin,
    Path(id): Path<String>,
    Json(b): Json<Chosen>,
) -> Answer<Json<Value>> {
    let shown = lock(&app.shown.0).take_if(|(list, of, _)| *list == b.list && *of == id);
    let Some((_, _, theirs)) = shown else {
        return refuse(
            StatusCode::CONFLICT,
            "This list is out of date. Open the page again.",
        );
    };
    let ids = (0..theirs.keys.len())
        .map(|_| random_hex(8))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let (users, keys) = app.store.change(|s| {
        let mut users = 0;
        // Whose chosen keys may follow them: who comes now, or joins an account that is here.
        let mut came = HashSet::new();
        for u in theirs.users {
            if !b.users.contains(&u.name) || not_the_user(&u).is_some() {
                continue;
            }
            if !s.users.contains_key(&u.name) {
                if s.users.len() >= MOST_USERS {
                    continue;
                }
                let role = if u.admin { Role::Admin } else { Role::User };
                let user = User {
                    role,
                    salt: u.salt,
                    hash: u.hash,
                    created: now(),
                };
                s.users.insert(u.name.clone(), user);
                users += 1;
            }
            came.insert(u.name);
        }
        let mut keys = 0;
        for (k, id) in theirs.keys.into_iter().zip(ids) {
            if !b.keys.contains(&k.id) || not_the_key(&k).is_some() {
                continue;
            }
            let owner = match to_me(&k) {
                true => me.name.clone(),
                false if came.contains(&k.owner) => k.owner.clone(),
                false => continue,
            };
            let full = s.keys.iter().filter(|o| o.owner == owner).count() >= MOST_KEYS;
            if full || s.keys.iter().any(|o| o.hash == k.hash) {
                continue;
            }
            let hint: Vec<char> = k.hint.chars().collect();
            s.keys.push(Key {
                id,
                name: short(&k.name),
                owner,
                hint: hint[hint.len().saturating_sub(4)..].iter().collect(),
                hash: k.hash.to_lowercase(),
                created: k.created,
                expires: k.expires,
                last_used: None,
                requests: 0,
            });
            keys += 1;
        }
        (users, keys)
    })?;
    Ok(Json(json!({ "users": users, "keys": keys })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_names_each_user_and_key_once() {
        let user = |name: &str, admin| json!({ "name": name, "admin": admin, "second_step": false, "limited": false });
        let read = |users: Vec<Value>| -> Theirs {
            serde_json::from_value(json!({ "users": users, "keys": [] })).unwrap()
        };
        assert!(each_once(&read(vec![
            user("kim", false),
            user("lee", true)
        ])));
        assert!(!each_once(&read(vec![
            user("kim", true),
            user("kim", false)
        ])));
        assert!(!good_name(".") && !good_name("..") && good_name("a.b"));
    }
}
