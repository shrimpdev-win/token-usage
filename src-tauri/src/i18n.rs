//! Native UI text. Long-lived errors retain their message and arguments until serialization.
pub(crate) mod window;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::Cell,
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    sync::atomic::{AtomicU8, Ordering},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    System,
    En,
    Ko,
    Zh,
    Ja,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    Ko,
    Zh,
    Ja,
}

impl Language {
    pub fn resolve(self) -> Locale {
        match self {
            Self::System => system_locale(),
            Self::En => Locale::En,
            Self::Ko => Locale::Ko,
            Self::Zh => Locale::Zh,
            Self::Ja => Locale::Ja,
        }
    }
}

#[cfg(any(windows, test))]
fn from_ui_language(langid: u16) -> Locale {
    // PRIMARYLANGID strips the sublanguage (including simplified/traditional Chinese).
    match langid & 0x03ff {
        0x12 => Locale::Ko,
        0x11 => Locale::Ja,
        0x04 => Locale::Zh,
        _ => Locale::En,
    }
}

#[cfg(windows)]
fn system_locale() -> Locale {
    from_ui_language(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
}

#[cfg(not(windows))]
fn system_locale() -> Locale {
    Locale::En
}

static ACTIVE: std::sync::LazyLock<AtomicU8> =
    std::sync::LazyLock::new(|| AtomicU8::new(system_locale() as u8));
thread_local! { static SCOPE: Cell<Option<Locale>> = const { Cell::new(None) }; }

pub(crate) fn activate(locale: Locale) {
    ACTIVE.store(locale as u8, Ordering::Release);
}

pub fn current() -> Locale {
    SCOPE
        .get()
        .unwrap_or_else(|| match ACTIVE.load(Ordering::Acquire) {
            1 => Locale::Ko,
            2 => Locale::Zh,
            3 => Locale::Ja,
            _ => Locale::En,
        })
}

/// Keep measurement, formatting and drawing within an operation in one language.
pub fn with_locale<R>(locale: Locale, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Locale>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPE.set(self.0);
        }
    }
    let _scope = Restore(SCOPE.replace(Some(locale)));
    f()
}

macro_rules! catalog {
    (static_text { $($key:ident => [$ko:literal, $en:literal, $zh:literal, $ja:literal],)* }
     messages { $($kind:ident / $make:ident ($($arg:ident),+) => [$k:literal, $e:literal, $z:literal, $j:literal],)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Text { $($key,)* }
        impl Text {
            pub fn at(self, locale: Locale) -> &'static str {
                match self { $(Self::$key => match locale {
                    Locale::Ko => $ko, Locale::En => $en, Locale::Zh => $zh, Locale::Ja => $ja,
                },)* }
            }
            pub fn get(self) -> &'static str { self.at(current()) }
        }
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub enum Message {
            Text(Text), Literal(String),
            $($kind { $($arg: Box<Message>,)+ },)*
        }
        impl Message {
            $(pub fn $make($($arg: impl Into<Self>),+) -> Self {
                Self::$kind { $($arg: Box::new($arg.into()),)+ }
            })*
            pub fn at(&self, locale: Locale) -> Cow<'_, str> {
                match self {
                    Self::Text(text) => text.at(locale).into(),
                    Self::Literal(value) => value.into(),
                    $(Self::$kind { $($arg),+ } => {
                        $(let $arg = $arg.at(locale);)+
                        Cow::Owned(match locale {
                            Locale::Ko => format!($k), Locale::En => format!($e),
                            Locale::Zh => format!($z), Locale::Ja => format!($j),
                        })
                    },)*
                }
            }
        }
        #[cfg(test)]
        #[test]
        fn every_entry_has_text_in_all_four_languages() {
            for locale in [Locale::Ko, Locale::En, Locale::Zh, Locale::Ja] {
                $(assert!(!Text::$key.at(locale).trim().is_empty());)*
                $({
                    let msg = Message::$make($(concat!("<", stringify!($arg), ">")),+);
                    let rendered = msg.at(locale);
                    $(assert!(rendered.contains(concat!("<", stringify!($arg), ">")), "{locale:?} {msg:?}");)+
                })*
            }
        }
    }
}

include!("i18n/catalog.rs");

/// Opaque identity for a session dismissal. Hash message variants and arguments before rendering.
pub(crate) fn issue_id<T: Hash + ?Sized>(cause: &T) -> String {
    let mut hash = DefaultHasher::new();
    cause.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

impl From<Text> for Message {
    fn from(key: Text) -> Self {
        Self::Text(key)
    }
}
impl From<String> for Message {
    fn from(value: String) -> Self {
        Self::Literal(value)
    }
}
impl From<&str> for Message {
    fn from(value: &str) -> Self {
        Self::Literal(value.into())
    }
}
impl From<Message> for String {
    fn from(msg: Message) -> Self {
        msg.to_string()
    }
}
impl From<std::io::Error> for Message {
    fn from(error: std::io::Error) -> Self {
        if let Some(msg) = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<Message>())
        {
            return msg.clone();
        }
        error.to_string().into()
    }
}
impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.at(current()))
    }
}
impl std::error::Error for Message {}
impl Serialize for Message {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.at(current()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dismissal_identity_uses_the_message_and_arguments_across_locales() {
        let cause = Message::recovery_failed("Codex", Text::DamagedRecovery);
        let id = issue_id(&cause);
        for locale in [Locale::En, Locale::Ko, Locale::Zh, Locale::Ja] {
            with_locale(locale, || assert_eq!(issue_id(&cause), id));
        }
        assert_ne!(
            id,
            issue_id(&Message::recovery_failed("Claude", Text::DamagedRecovery))
        );
        assert_ne!(id, issue_id(&Message::from(Text::DamagedRecovery)));
    }

    #[test]
    fn maps_windows_ui_language_and_sublanguages() {
        for (id, expected) in [
            (0x0412, Locale::Ko),
            (0x0411, Locale::Ja),
            (0x0804, Locale::Zh),
            (0x0404, Locale::Zh),
            (0x0c04, Locale::Zh),
            (0x0409, Locale::En),
            (0x040c, Locale::En),
            (0, Locale::En),
        ] {
            assert_eq!(from_ui_language(id), expected);
        }
    }
}
