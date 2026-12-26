//! The first artist of the current song, as Apple Music lists them. The credit alone cannot
//! tell «A, B & C» from a band whose name has a comma, like «Black Country, New Road».

use super::player::Player;
use crate::{engine::Command, model::Track};
use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, Mutex},
};

#[derive(Default)]
struct Cache {
    known: HashMap<String, Option<String>>,
    pending: HashSet<String>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// `None` while Apple Music is being asked, `Some(None)` when it cannot say.
pub(super) fn lookup(player: &Player, track: &Track) -> Option<Option<String>> {
    if !track.in_catalog() {
        return Some(None);
    }
    let Ok(mut cache) = CACHE.lock() else { return Some(None) };
    if let Some(name) = cache.known.get(&track.id) {
        return Some(name.clone());
    }
    if !player.has_catalog() {
        return Some(None);
    }
    if cache.pending.insert(track.id.clone()) {
        player.send(Command::MainArtist(track.clone()));
    }
    None
}

/// `Event::MainArtist`.
pub(super) fn receive(id: String, name: Option<String>) {
    let Ok(mut cache) = CACHE.lock() else { return };
    cache.pending.remove(&id);
    cache.known.insert(id, name);
}
