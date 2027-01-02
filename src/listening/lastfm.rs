//! Public reads of Last.fm: they need the account's API key and user name, never its secret.

use super::{Account, Play};
use serde_json::Value;

const API: &str = "https://ws.audioscrobbler.com/2.0/";

/// Why Last.fm gave no answer: its own error number, or nothing when it was not reached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refusal(pub Option<u64>);

impl Refusal {
    /// The account hides its recent listening from everyone but itself.
    pub const HIDDEN: u64 = 17;
}

async fn ask_once(client: &reqwest::Client, account: &Account, method: &str, params: &[(&str, &str)]) -> Result<Value, Refusal> {
    let unreached = |error: String| {
        crate::journal::warn("listening", format!("Last.fm {method} failed: {error}"));
        Refusal(None)
    };
    let answer = client.get(API)
        // Last.fm asks every application to say who it is.
        .header(reqwest::header::USER_AGENT, concat!("JuniperMusic/", env!("CARGO_PKG_VERSION")))
        .query(&[("method", method), ("api_key", account.key.as_str()), ("format", "json")])
        .query(params)
        // The error's own text would show the address with the key in it.
        .send().await.map_err(|error| unreached(error.without_url().to_string()))?;
    let status = answer.status();
    let bytes = crate::catalog::limited_body(answer, 4 * 1024 * 1024).await
        .map_err(|_| unreached(format!("HTTP {status}")))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| unreached(format!("HTTP {status}, not JSON")))?;
    match value.get("error") {
        Some(code) => {
            crate::journal::warn("listening", format!("Last.fm {method} answered error {code}"));
            Err(Refusal(Some(number(code))))
        }
        None => Ok(value),
    }
}

/// Asks, and once more when Last.fm fails for a moment.
async fn call(client: &reqwest::Client, account: &Account, method: &str, params: &[(&str, &str)]) -> Result<Value, Refusal> {
    match ask_once(client, account, method, params).await {
        // Not reached, or one of its passing faults.
        Err(Refusal(None | Some(8 | 11 | 16 | 29))) => {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            ask_once(client, account, method, params).await
        }
        answer => answer,
    }
}

/// Last.fm gives a lone item as an object rather than a list of one.
fn list(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    }
}

fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn plays(answer: &Value) -> Vec<Play> {
    list(&answer["recenttracks"]["track"]).into_iter()
        // The song playing now has no time yet.
        .filter(|track| number(&track["date"]["uts"]) > 0)
        .map(|track| Play {
            at: i64::try_from(number(&track["date"]["uts"])).unwrap_or(0),
            artist: text(&track["artist"]["#text"]),
            title: text(&track["name"]),
            album: text(&track["album"]["#text"]),
            ..Play::default()
        })
        .collect()
}

/// The history of `user` since `from`, newest pages first, and how many plays there are in all.
pub(super) async fn history(client: &reqwest::Client, account: &Account, user: &str, from: i64, pages: u64)
    -> Result<(Vec<Play>, u64), Refusal> {
    let from = from.to_string();
    let mut all = Vec::new();
    let mut total = 0;
    for page in 1..=pages {
        let page_text = page.to_string();
        let answer = match call(client, account, "user.getRecentTracks",
            &[("user", user), ("from", &from), ("limit", "200"), ("page", &page_text)]).await
        {
            Ok(answer) => answer,
            // The newest pages are worth showing even when an older one fails.
            Err(_) if page > 1 => break,
            Err(refusal) => return Err(refusal),
        };
        let attributes = &answer["recenttracks"]["@attr"];
        total = number(&attributes["total"]);
        all.extend(plays(&answer));
        if page >= number(&attributes["totalPages"]) {
            break;
        }
    }
    Ok((all, total))
}

/// Song lengths in milliseconds by lowercase artist and title: the history has none.
pub(super) async fn lengths(client: &reqwest::Client, account: &Account)
    -> std::collections::HashMap<(String, String), u64> {
    let answer = call(client, account, "user.getTopTracks",
        &[("user", account.user.as_str()), ("period", "1month"), ("limit", "500")]).await.unwrap_or_default();
    list(&answer["toptracks"]["track"]).into_iter()
        .filter_map(|track| {
            let seconds = number(&track["duration"]);
            (seconds > 0).then(|| ((text(&track["artist"]["name"]).to_lowercase(), text(&track["name"]).to_lowercase()), seconds * 1000))
        })
        .collect()
}

/// The people the account follows.
pub(super) async fn followed(client: &reqwest::Client, account: &Account) -> Vec<String> {
    let answer = call(client, account, "user.getFriends", &[("user", account.user.as_str()), ("limit", "24")])
        .await.unwrap_or_default();
    list(&answer["friends"]["user"]).into_iter().map(|user| text(&user["name"])).filter(|name| !name.is_empty()).collect()
}

/// The tags listeners gave an artist, the strongest first.
pub(super) async fn tags(client: &reqwest::Client, account: &Account, artist: &str) -> Vec<(String, u32)> {
    let answer = call(client, account, "artist.getTopTags", &[("artist", artist), ("autocorrect", "1")])
        .await.unwrap_or_default();
    list(&answer["toptags"]["tag"]).into_iter()
        .take(6)
        .map(|tag| (text(&tag["name"]), u32::try_from(number(&tag["count"])).unwrap_or(0)))
        .filter(|(name, weight)| !name.is_empty() && *weight > 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_song_playing_now_and_a_lone_track_are_read() {
        let answer = serde_json::json!({"recenttracks": {"track": [
            {"name": "now", "artist": {"#text": "A"}, "@attr": {"nowplaying": "true"}},
            {"name": "then", "artist": {"#text": "A"}, "album": {"#text": "B"}, "date": {"uts": "100"}},
        ]}});
        assert_eq!(plays(&answer).len(), 1);
        let one = serde_json::json!({"recenttracks": {"track": {"name": "x", "date": {"uts": "5"}}}});
        assert_eq!(plays(&one)[0].at, 5);
    }
}
