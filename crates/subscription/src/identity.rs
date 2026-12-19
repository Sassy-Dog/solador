//! A one-way fingerprint of the subscription a machine is signed in to, so a
//! later reading can tell whether two machines hold the same subscription
//! without either revealing an account ID.
//!
//! The two IDs a fingerprint is made of are read from a file Claude Code or
//! Codex already keeps, hashed on this machine, and dropped: nothing here stores
//! one, logs one or puts one in a `Debug`. The hash is what is kept, in
//! [`crate::schedule`]'s file. The fingerprint is a hash of
//! `solador-plan-v1`, the provider and both IDs, so it is not the ID and it
//! differs between providers. This crate sends it nowhere; a host's
//! agent serves it ([`crate::report`]).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::Provider;

/// The domain-separation prefix. Changing it changes every fingerprint, so it
/// is pinned by a test.
const DOMAIN: &str = "solador-plan-v1";

/// A subscription's one-way fingerprint: SHA-256, 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Exactly 64 lowercase hex characters, or `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 64 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(text, &mut bytes).ok()?;
        Some(Fingerprint(bytes))
    }

    /// The 64 lowercase hex characters.
    #[must_use]
    pub fn to_hex(self) -> String {
        hex::encode(self.0)
    }

    /// The first 12 hex characters: enough to tell two apart in a log line.
    #[must_use]
    pub fn short(self) -> String {
        self.to_hex()[..12].to_owned()
    }
}

impl std::fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        // The message names no input: it can be a hand-edited value.
        Fingerprint::parse(&text)
            .ok_or_else(|| serde::de::Error::custom("not a 64-character lowercase hex fingerprint"))
    }
}

/// The fingerprint of `provider`'s subscription from its two IDs, or `None`
/// when either is blank or holds a NUL (the separator). Space around an ID is not
/// part of it, so a padded copy on another machine is the same subscription.
#[must_use]
pub fn fingerprint(provider: Provider, ids: [&str; 2]) -> Option<Fingerprint> {
    let ids = ids.map(str::trim);
    if ids.iter().any(|id| id.is_empty() || id.contains('\0')) {
        return None;
    }
    let mut hash = Sha256::new();
    for (i, part) in [DOMAIN, provider.id(), ids[0], ids[1]]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            hash.update([0u8]);
        }
        hash.update(part.as_bytes());
    }
    Some(Fingerprint(hash.finalize().into()))
}

/// The subscription a card last belonged to, and since when (unix seconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Identity {
    pub fingerprint: Option<Fingerprint>,
    pub since: Option<u64>,
}

impl Identity {
    /// Records a reading. Returns true only when a known identity was replaced
    /// by a different one. `None` (an unreadable profile) changes nothing, and
    /// the first identity seen is adopted without counting as a change.
    pub fn note(&mut self, seen: Option<Fingerprint>, now: u64) -> bool {
        let Some(seen) = seen else { return false };
        if self.fingerprint == Some(seen) {
            return false;
        }
        let replaced = self.fingerprint.is_some();
        self.fingerprint = Some(seen);
        self.since = Some(now);
        replaced
    }

    /// Whether a finished reading may be kept: only one that names another
    /// account than the known one may not.
    #[must_use]
    pub fn accepts(&self, reading: Option<Fingerprint>) -> bool {
        self.fingerprint.is_none() || reading.is_none() || self.fingerprint == reading
    }

    /// Makes this the account of a reading just kept. Unlike
    /// [`note`](Self::note), `None` forgets the known one: the machine named
    /// nobody before and after the request, so the figures are nobody's.
    pub fn attribute(&mut self, reading: Option<Fingerprint>, now: u64) {
        if reading.is_none() {
            *self = Identity::default();
        }
        self.note(reading, now);
    }
}

/// Deserializers that take one wrongly typed field as absent instead of failing
/// the whole file, and that never buffer the value they skip. The files these
/// read hold tokens and API keys, so a field is either named and typed or
/// consumed unseen; `serde_json`'s error text is never surfaced for them.
pub(crate) mod lenient {
    use std::marker::PhantomData;

    use serde::de::value::MapAccessDeserializer;
    use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

    fn drain_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(())
    }

    fn drain_seq<'de, A: SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(())
    }

    /// A JSON string, or `None` for anything else.
    struct Text;

    impl<'de> Visitor<'de> for Text {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a string")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_owned()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map).map(|()| None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq).map(|()| None)
        }
    }

    /// `deserialize_with` for an `Option<String>` field.
    pub(crate) fn string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        d.deserialize_any(Text)
    }

    /// A JSON object read as `T`, or `None` for anything else.
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = Option<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map)).map(Some)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq).map(|()| None)
        }
    }

    /// `deserialize_with` for an `Option<T>` field that is an object.
    pub(crate) fn object<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        d.deserialize_any(Object(PhantomData))
    }

    /// A whole document that must be a JSON object: an array, a string or a
    /// number is an error, as a derived struct would otherwise take an array.
    pub(crate) struct Document<T>(pub(crate) T);

    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Document<T> {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V<T>(PhantomData<T>);
            impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
                type Value = Document<T>;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("an object")
                }
                fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                    T::deserialize(MapAccessDeserializer::new(map)).map(Document)
                }
            }
            d.deserialize_map(V(PhantomData))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(id: &str) -> Fingerprint {
        fingerprint(Provider::Claude, [id, "org-1"]).unwrap()
    }

    #[test]
    fn the_fingerprint_is_pinned_so_every_build_agrees() {
        let claude = fingerprint(Provider::Claude, ["acct-1", "org-1"]).unwrap();
        assert_eq!(
            claude.to_hex(),
            "faba2771c17ea51d091cb08468a4dee21c760c213829153d0de4b38db5ae9a99"
        );
        assert_eq!(claude.short(), "faba2771c17e");
        let codex = fingerprint(Provider::Codex, ["acct-1", "user-1"]).unwrap();
        assert_eq!(
            codex.to_hex(),
            "b9f6a6a5b7571a0ffec3b9cf84c4290c6d8b0affda57c42c07cb846b2301e643"
        );
    }

    /// Negative control: hash the IDs as given and every padded copy differs.
    #[test]
    fn a_padded_id_gives_the_same_fingerprint() {
        let plain = fingerprint(Provider::Claude, ["acct-1", "org-1"]);
        for padded in [[" acct-1", "org-1"], ["acct-1", "org-1\n"]] {
            assert_eq!(fingerprint(Provider::Claude, padded), plain, "{padded:?}");
        }
    }

    #[test]
    fn a_missing_id_is_no_fingerprint() {
        for ids in [["", "org-1"], ["acct-1", " "], ["a\0b", "org-1"]] {
            assert_eq!(fingerprint(Provider::Claude, ids), None);
        }
    }

    #[test]
    fn an_unreadable_profile_keeps_the_identity_and_a_different_one_replaces_it() {
        let (a, b) = (fp("acct-1"), fp("acct-2"));
        let mut id = Identity::default();
        assert!(!id.note(Some(a), 10));
        assert!(!id.note(None, 20));
        assert_eq!((id.fingerprint, id.since), (Some(a), Some(10)));
        assert!(id.note(Some(b), 30));
        assert_eq!(id.since, Some(30));
        assert!(id.accepts(Some(b)) && !id.accepts(Some(a)) && id.accepts(None));
        assert!(Identity::default().accepts(None));
        id.attribute(Some(b), 40);
        assert_eq!((id.fingerprint, id.since), (Some(b), Some(30)));
        id.attribute(None, 50);
        assert_eq!(id, Identity::default());
    }

    #[test]
    fn parse_refuses_anything_but_64_lowercase_hex() {
        let good = fp("acct-1").to_hex();
        assert_eq!(Fingerprint::parse(&good), Some(fp("acct-1")));
        assert_eq!(Fingerprint::parse(&good[..63]), None);
        assert_eq!(Fingerprint::parse(&good.to_uppercase()), None);
        assert_eq!(Fingerprint::parse("../x"), None);
        assert_eq!(Fingerprint::parse(&format!("{good}0")), None);
    }

    #[test]
    fn serde_is_the_64_hex_and_debug_is_the_short_form() {
        let f = fp("acct-1");
        let json = serde_json::to_string(&f).unwrap();
        assert_eq!(json, format!("\"{}\"", f.to_hex()));
        assert_eq!(serde_json::from_str::<Fingerprint>(&json).unwrap(), f);
        assert!(serde_json::from_str::<Fingerprint>("\"abc\"").is_err());
        assert_eq!(format!("{f:?}"), f.short());
    }
}
