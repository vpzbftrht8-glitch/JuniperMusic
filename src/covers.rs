//! Covers the listener gives by link for their own uploaded albums, which Apple Music often
//! has no picture for.

use std::{collections::BTreeMap, sync::RwLock, time::Duration};

const MAX_PAGE: usize = 2 * 1024 * 1024;
const MAX_PICTURE: usize = 24 * 1024 * 1024;

static LINKS: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());

/// What an album is remembered by.
pub fn key(artist: &str, album: &str) -> String {
    format!("{}\u{1f}{}", artist.trim().to_lowercase(), album.trim().to_lowercase())
}

/// Takes over the links the settings hold.
pub fn set_all(links: &BTreeMap<String, String>) {
    links.clone_into(&mut LINKS.write().unwrap_or_else(std::sync::PoisonError::into_inner));
}

pub fn find(artist: &str, album: &str) -> Option<String> {
    LINKS.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key(artist, album)).cloned()
}

/// Whether the listener gave this address, so it may be loaded from a host of their choice.
pub fn given(address: &str) -> bool {
    LINKS.read().unwrap_or_else(std::sync::PoisonError::into_inner).values().any(|link| link == address)
}

fn web(address: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(address.trim()).ok()?;
    (url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

/// The picture a page names for itself (`og:image`), as album pages on Bandcamp do.
fn page_picture(page: &str) -> Option<String> {
    page.split('<').filter(|tag| tag.starts_with("meta ") && tag.contains("\"og:image\""))
        .find_map(|tag| tag.split_once("content=\"")?.1.split_once('"'))
        .map(|(address, _)| address.replace("&amp;", "&"))
}

fn is_picture(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}

async fn fetch(client: &reqwest::Client, url: reqwest::Url) -> Option<Vec<u8>> {
    let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    crate::catalog::limited_body(response, MAX_PICTURE).await.ok()
}

/// The address of the picture behind `link`: the link itself, or the picture of its page.
pub async fn resolve(link: &str) -> Option<String> {
    let url = web(link)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("JuniperMusic/", env!("CARGO_PKG_VERSION")))
        .build().ok()?;
    let body = fetch(&client, url.clone()).await?;
    if is_picture(&body) {
        return Some(url.into());
    }
    if body.len() > MAX_PAGE {
        return None;
    }
    let picture = web(&page_picture(&String::from_utf8_lossy(&body))?)?;
    is_picture(&fetch(&client, picture.clone()).await?).then(|| picture.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_names_its_picture() {
        let page = r#"<head><meta name="x" content="y"><meta property="og:image" content="https://f4.bcbits.com/img/a1_5.jpg?a=1&amp;b=2"></head>"#;
        assert_eq!(page_picture(page).unwrap(), "https://f4.bcbits.com/img/a1_5.jpg?a=1&b=2");
        assert!(page_picture("<head></head>").is_none());
        assert!(web("http://example.com/a.png").is_none());
        assert_eq!(key(" Band ", "Album"), key("band", "album"));
    }
}
