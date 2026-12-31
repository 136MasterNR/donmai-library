//! Tags typed with spaces: "spice and wolf" for the tag spice_and_wolf.

/// Typed or pasted text with every run of whitespace (newlines and tabs too) made a single space, and no
/// space at either end.
pub fn tidy(text: &str) -> String { text.split_whitespace().collect::<Vec<_>>().join(" ") }

/// The most words one tag can be typed with.
pub const MAX_WORDS: usize = 5;

/// A word that can be one of several words of a tag: not a finished tag, a metatag or a wildcard.
fn plain(w: &str) -> bool { !w.is_empty() && !w.contains(['_', ':', '*']) }

/// The words at the end of `text` that could together be one tag, oldest first, in lower case.
/// An operator ("-" or "~") starts the phrase and is left out.
pub fn trailing(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in text.split_whitespace().rev() {
        let bare = w.trim_start_matches(['-', '~']);
        if !plain(bare) { break; }
        out.push(bare.to_lowercase());
        if bare.len() != w.len() || out.len() == MAX_WORDS { break; }
    }
    out.reverse();
    out
}

/// `text` with its last `span` words replaced by `tag`, keeping the operator the phrase began with.
pub fn replace_tail(text: &str, span: usize, tag: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let keep = words.len().saturating_sub(span);
    let op: String = words.get(keep).map(|w| w.chars().take_while(|c| matches!(*c, '-' | '~')).collect()).unwrap_or_default();
    let mut out: String = words[..keep].iter().map(|w| format!("{w} ")).collect();
    out.push_str(&format!("{op}{tag} "));
    out
}

/// Joins neighbouring words into one tag wherever `is_tag` accepts the result,
/// longest first: "spice and wolf" becomes "spice_and_wolf".
pub fn merge(typed: &str, is_tag: &mut dyn FnMut(&str) -> bool) -> String {
    let words: Vec<&str> = typed.split_whitespace().collect();
    let (mut out, mut i) = (vec![], 0);
    'next: while i < words.len() {
        let op: String = words[i].chars().take_while(|c| matches!(*c, '-' | '~')).collect();
        for len in (2..=MAX_WORDS.min(words.len() - i)).rev() {
            let bare: Vec<String> = words[i..i + len].iter().enumerate()
                .map(|(k, w)| (if k == 0 { &w[op.len()..] } else { *w }).to_lowercase()).collect();
            if !bare.iter().all(|w| plain(w)) { continue; }
            let joined = bare.join("_");
            if is_tag(&joined) { out.push(format!("{op}{joined}")); i += len; continue 'next; }
        }
        out.push(words[i].to_string());
        i += 1;
    }
    out.join(" ")
}

/// Suggestions kept for a shorter start of `word` (its words joined by "_"), narrowed to the ones that still fit
/// it: shown at once while the real answer is on its way. Only for a start that covered the same number of words.
pub fn preview<T: Clone>(cache: &std::collections::HashMap<String, (usize, Vec<T>)>, word: &str, fits: impl Fn(&T, &str) -> bool) -> Option<(usize, Vec<T>)> {
    let words = word.split('_').count();
    let (_, (span, hits)) = cache.iter()
        .filter(|(k, (span, _))| k.len() < word.len() && word.starts_with(k.as_str()) && *span == words && k.split('_').count() == words)
        .max_by_key(|(k, _)| k.len())?;
    let near: Vec<T> = hits.iter().filter(|h| fits(h, word)).cloned().collect();
    (!near.is_empty()).then_some((*span, near))
}
