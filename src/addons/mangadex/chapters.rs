//! Chapter order, language and group choice, and the number jump. Pure.

#[derive(Clone, Default)]
pub struct Chapter {
    pub id: String,
    pub number: Option<String>,
    pub volume: Option<String>,
    pub title: String,
    pub lang: String,
    pub group: String,
    pub pages: u32,
    pub published: String,
}

/// One chapter number, with every language and group that has it.
#[derive(Clone)]
pub struct Slot {
    pub number: Option<String>,
    pub volume: Option<String>,
    pub variants: Vec<Chapter>,
}

fn decimal(s: &Option<String>) -> Option<f64> { s.as_deref()?.parse().ok() }

impl Slot {
    pub fn label(&self) -> String { self.number.as_ref().map_or_else(|| "Oneshot".into(), |n| format!("Ch. {n}")) }

    /// The chapter shown for a language: of the group last read, else a saved one, else the newest.
    pub fn pick(&self, lang: &str, group: &str, saved: &dyn Fn(&str) -> bool) -> Option<&Chapter> {
        let of: Vec<&Chapter> = self.variants.iter().filter(|c| c.lang == lang).collect();
        of.iter().find(|c| !group.is_empty() && c.group == group)
            .or_else(|| of.iter().find(|c| saved(&c.id)))
            .or_else(|| of.iter().max_by(|a, b| a.published.cmp(&b.published)))
            .copied()
    }

    pub fn has(&self, id: &str) -> bool { self.variants.iter().any(|c| c.id == id) }

    pub fn languages(&self) -> Vec<&str> {
        let mut l: Vec<&str> = self.variants.iter().map(|c| c.lang.as_str()).collect();
        l.sort_unstable();
        l.dedup();
        l
    }
}

/// Every number in any language, by volume (none counts as the latest) and then number. Oneshots go by date.
pub fn slots(mut all: Vec<Chapter>) -> Vec<Slot> {
    all.sort_by(|a, b| a.published.cmp(&b.published));
    let mut out: Vec<Slot> = vec![];
    for c in all {
        let same = c.number.as_ref().and_then(|n| out.iter().position(|s| s.number.as_ref() == Some(n)));
        match same {
            Some(k) => {
                if out[k].volume.is_none() { out[k].volume = c.volume.clone(); }
                out[k].variants.push(c);
            }
            None => out.push(Slot { number: c.number.clone(), volume: c.volume.clone(), variants: vec![c] }),
        }
    }
    // Stable, so oneshots keep their date order.
    out.sort_by(|a, b| {
        let key = |s: &Slot| (if s.number.is_none() { -1.0 } else { decimal(&s.volume).unwrap_or(f64::MAX) }, decimal(&s.number).unwrap_or(-1.0));
        let (x, y) = (key(a), key(b));
        x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1))
    });
    out
}

pub fn languages(slots: &[Slot]) -> Vec<String> {
    let mut l: Vec<String> = slots.iter().flat_map(|s| s.variants.iter().map(|c| c.lang.clone())).collect();
    l.sort();
    l.dedup();
    l
}

/// The language to open in: the one asked for, else the original, else the first there is.
pub fn language(slots: &[Slot], wanted: &str, original: &str) -> String {
    let all = languages(slots);
    [wanted, original].into_iter().find(|l| all.iter().any(|x| x == l)).map(String::from).or_else(|| all.first().cloned()).unwrap_or_else(|| wanted.to_string())
}

/// The slot holding the number nearest to the typed one, among those readable in the language.
pub fn jump(slots: &[Slot], typed: &str, lang: &str) -> Option<usize> {
    let want: f64 = typed.trim().parse().ok()?;
    slots.iter().enumerate().filter(|(_, s)| s.variants.iter().any(|c| c.lang == lang))
        .filter_map(|(k, s)| Some((k, (decimal(&s.number)? - want).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
}

/// The next or previous slot readable in the language.
pub fn step(slots: &[Slot], from: usize, lang: &str, forward: bool) -> Option<usize> {
    let readable = |k: &usize| slots[*k].variants.iter().any(|c| c.lang == lang);
    if forward { (from + 1..slots.len()).find(readable) } else { (0..from.min(slots.len())).rev().find(readable) }
}

/// Whole numbers missing between two chapters, named on the end card. Decimal extras are not gaps.
pub fn gap(a: &Slot, b: &Slot) -> Option<String> {
    let (x, y) = (decimal(&a.number)?.floor() as i64, decimal(&b.number)?.floor() as i64);
    match y - x {
        ..=1 => None,
        2 => Some(format!("Chapter {} is not available", x + 1)),
        _ => Some(format!("Chapters {} to {} are not available", x + 1, y - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(id: &str, number: &str, lang: &str) -> Chapter { Chapter { id: id.into(), number: Some(number.into()), lang: lang.into(), pages: 1, ..Default::default() } }

    #[test]
    fn order_jump_and_gaps() {
        let s = slots(vec![chapter("c", "10", "en"), chapter("a", "2", "en"), chapter("b", "2.5", "fr"), chapter("d", "2", "fr")]);
        assert_eq!(s.len(), 3);
        assert_eq!(step(&s, 0, "en", true), Some(2));
        assert_eq!(jump(&s, "3", "en"), Some(0));
        assert_eq!(gap(&s[0], &s[1]), None);
        assert_eq!(gap(&s[1], &s[2]).as_deref(), Some("Chapters 3 to 9 are not available"));
    }
}
