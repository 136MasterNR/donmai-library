//! The fallback: Danbooru's translation notes, written by people, drawn over the regions they mark.
use crate::browser;

/// A note's box in the original picture's pixels, and its text.
pub struct Note { pub x: f32, pub y: f32, pub width: f32, pub height: f32, pub text: String }

/// The active notes of a post, through the site's shared rate limit.
pub fn fetch(post: u64) -> Result<Vec<Note>, String> {
    let id = post.to_string();
    let v = browser::api("notes.json", &[("search[post_id]", id.as_str()), ("search[is_active]", "true"), ("limit", "200")])?;
    let n = |v: &serde_json::Value| v.as_f64().unwrap_or(0.0) as f32;
    Ok(v.as_array().into_iter().flatten()
        .filter(|note| note["is_active"].as_bool() != Some(false))
        .map(|note| Note { x: n(&note["x"]), y: n(&note["y"]), width: n(&note["width"]), height: n(&note["height"]), text: plain(note["body"].as_str().unwrap_or("")) })
        .filter(|note| !note.text.is_empty())
        .collect())
}

/// A note's HTML as plain text.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else { rest = &rest[open..]; break };
        let tag = rest[open + 1..open + close].trim().to_ascii_lowercase();
        if tag.starts_with("br") || tag.starts_with("/p") || tag.starts_with("/div") { out.push('\n'); }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    // "&amp;" last, so that an escaped entity stays as written.
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ").replace("&amp;", "&").trim().to_string()
}
