use crate::messages::MESSAGES;
use slint::SharedString;
use std::{cell::Cell, collections::HashMap, sync::LazyLock};

thread_local! { static EN: Cell<bool> = const { Cell::new(false) }; }
pub fn english() -> bool {
    EN.get()
}
pub fn select(lang: &str) -> anyhow::Result<()> {
    anyhow::ensure!(matches!(lang, "ru" | "en"), "Unsupported language");
    slint::select_bundled_translation(lang)?;
    EN.set(lang == "en");
    Ok(())
}

static LABELS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    MESSAGES
        .iter()
        .copied()
        .filter(|(k, _)| !k.contains("{}"))
        .collect()
});

static TEMPLATES: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
    let mut rows = MESSAGES
        .iter()
        .copied()
        .filter(|(k, _)| k.contains("{}"))
        .collect::<Vec<_>>();
    rows.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    rows
});

pub fn label(s: &str) -> &str {
    if english() {
        LABELS.get(s).copied().unwrap_or(s)
    } else {
        s
    }
}

// Match only complete service message templates. Leave user text and OS diagnostics intact.
fn translate(s: &str, depth: usize) -> String {
    if depth > 4 || s.is_ascii() {
        return s.to_owned();
    }
    if let Some(value) = LABELS.get(s) {
        return (*value).to_owned();
    }
    if s.contains("; ") && s.starts_with("Запись ") {
        return s
            .split("; ")
            .map(|part| translate(part, depth + 1))
            .collect::<Vec<_>>()
            .join("; ");
    }
    if let Some((head, tail)) = s.split_once(": ")
        && let Some(prefix) = LABELS.get(head)
    {
        return format!("{prefix}: {}", translate(tail, depth + 1));
    }
    for &(pattern, localized) in TEMPLATES.iter() {
        let Some((start, rest)) = pattern.split_once("{}") else {
            continue;
        };
        let Some(mut text) = s.strip_prefix(start) else {
            continue;
        };
        let mut captures = Vec::new();
        let mut parts = rest.split("{}").peekable();
        while let Some(delimiter) = parts.next() {
            if parts.peek().is_none() {
                if let Some(value) = text.strip_suffix(delimiter) {
                    captures.push(value);
                }
                break;
            }
            let Some((value, remaining)) = text.split_once(delimiter) else {
                break;
            };
            captures.push(value);
            text = remaining;
        }
        let mut output = localized.split("{}");
        let mut result = output.next().unwrap().to_string();
        if captures.len() != localized.matches("{}").count() {
            continue;
        }
        for (value, literal) in captures.into_iter().zip(output) {
            if result.ends_with(": ") || result.ends_with(" — ") {
                result.push_str(&translate(value, depth + 1));
            } else {
                result.push_str(value);
            }
            result.push_str(literal);
        }
        return result;
    }
    s.to_owned()
}

pub fn message(s: impl AsRef<str>) -> SharedString {
    if english() {
        translate(s.as_ref(), 0).into()
    } else {
        s.as_ref().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_round_trip() {
        for &(src, dst) in MESSAGES {
            let input = src.replace("{}", "17");
            assert_eq!(translate(&input, 0), dst.replace("{}", "17"), "{src}");
        }
        assert_eq!(
            translate("Запись 3 — Профиль не найден", 0),
            "Entry 3 — Profile not found"
        );
        assert_eq!(
            translate("Не удалось загрузить список «Мои сайты»", 0),
            "Could not download “Мои сайты”"
        );
        assert_eq!(
            translate("Сбой сторонней программы", 0),
            "Сбой сторонней программы"
        );
    }
}
