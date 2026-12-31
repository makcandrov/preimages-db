#![doc = include_str!("../README.md")]

use std::path::Path;

use alloy_primitives::{B256, Bytes, keccak256};
use auto_impl::auto_impl;
use bytesklad::{DbRO, DbRW, DbRead, DbWrite};

pub use bytesklad::{DEFAULT_INDEX_MAP_SIZE, Error, Result};

#[cfg(feature = "alloy-preimages")]
mod alloy_preimages;

mod options;
pub use options::{DEFAULT_BUCKETS, Options};

/// Length of an untruncated key, in bytes.
pub const FULL_KEY_LEN: usize = 32;

/// Shortest stored key this crate will accept, in bytes.
///
/// Truncation stays lossless only while no two images share their first `N`
/// bytes, so `N` is really a security parameter: `8N` bits against the
/// birthday bound. At `N = 16` that is 128 bits, which keeps the odds of *any*
/// collision near `2^-65` across four billion entries and near `2^-49` across
/// a trillion — a database far larger than one that would fit on disk.
///
/// Below 16 the margin erodes quickly: 12 bytes is down to roughly `2^-17` at
/// a trillion entries, which is no longer a number to bet a lost entry on,
/// since the loser of a collision is dropped on insert and reported absent
/// from then on. So 16 is the floor, and [`DEFAULT_KEY_LEN`] leaves four more
/// bytes of headroom on top of it.
pub const MIN_KEY_LEN: usize = 16;

/// Stored key length used when the `N` parameter is left off a handle.
pub const DEFAULT_KEY_LEN: usize = 20;

/// Witness for a stored key length, used only to carry [`ValidKeyLen`].
///
/// Never constructed. It exists so that a bound can be written about `N`,
/// which the language does not otherwise let you do on stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyLen<const N: usize>;

/// Implemented for exactly those [`KeyLen`] between [`MIN_KEY_LEN`] and
/// [`FULL_KEY_LEN`], and sealed so that no one can widen the set.
///
/// Both handles require it, so `PreimagesDbRO<8>` is not a type you can name,
/// let alone build. This is the only place `N` is ever validated: everything
/// downstream of it takes `MIN_KEY_LEN <= N <= FULL_KEY_LEN` for granted,
/// because the bound rides along on the handle.
///
/// Generic code over `N` has to repeat the bound, which is the point — it is
/// checked where it is written, by `cargo check`, rather than deferred to
/// whoever eventually picks a concrete `N`:
///
/// ```
/// use preimages_db::{KeyLen, PreimagesDbRO, Result, ValidKeyLen};
///
/// fn load<const N: usize>(path: &str) -> Result<PreimagesDbRO<N>>
/// where
///     KeyLen<N>: ValidKeyLen,
/// {
///     PreimagesDbRO::<N>::open(path)
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a valid stored key length",
    label = "a stored key must be between `MIN_KEY_LEN` and 32 bytes",
    note = "a shorter key cannot rule out image collisions, and a longer one has no image bytes \
            left to store; see the key truncation section of the `preimages-db` documentation"
)]
pub trait ValidKeyLen: sealed::Sealed {
    /// The stored key length this witness stands for.
    const LEN: usize;

    /// Whether keys of this length are truncated, i.e. whether `LEN < 32`.
    const IS_TRUNCATED: bool = Self::LEN < FULL_KEY_LEN;
}

mod sealed {
    pub trait Sealed {}
}

macro_rules! impl_valid_key_len {
    ($($n:literal),+ $(,)?) => {$(
        impl sealed::Sealed for KeyLen<$n> {}
        impl ValidKeyLen for KeyLen<$n> {
            const LEN: usize = $n;
        }
    )+};
}

// The source of truth for the accepted range. `macro_rules!` cannot count, so
// the endpoints are cross-checked against the constants just below.
impl_valid_key_len!(
    16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32
);

const _: fn() = || {
    fn assert_valid<const N: usize>()
    where
        KeyLen<N>: ValidKeyLen,
    {
    }
    // Fails to compile if the list above stops short of either constant. It
    // cannot catch the list reaching *past* MIN_KEY_LEN, so widen with care.
    assert_valid::<MIN_KEY_LEN>();
    assert_valid::<FULL_KEY_LEN>();
    assert_valid::<DEFAULT_KEY_LEN>();
};

/// The first `N` bytes of `image`, which is what is stored on disk.
///
/// The bound is what makes this infallible: `N <= 32` is exactly the condition
/// under which the chunk exists.
#[inline]
fn prefix<const N: usize>(image: &B256) -> &[u8; N]
where
    KeyLen<N>: ValidKeyLen,
{
    image.0.first_chunk().unwrap()
}

/// A keccak256 preimage database open for reading.
///
/// Any number of readers may run concurrently with each other and with a
/// [`PreimagesDbRW`], each in a process of its own. Within one process a
/// path is open once, through a single handle shared between threads.
///
/// `N` is the number of leading image bytes kept on disk; see
/// [key truncation](crate#key-truncation) for how to choose it.
///
/// Reads live on the [`PreimagesDbRead`] trait, which must be in scope to call
/// them.
pub struct PreimagesDbRO<const N: usize = DEFAULT_KEY_LEN>
where
    KeyLen<N>: ValidKeyLen,
{
    db: DbRO<N>,
}

/// A keccak256 preimage database open for reading and writing.
///
/// Only one writer may exist for a path at a time, across all processes. The
/// handle is [`Sync`], so inserts may be issued from several threads at once.
///
/// `N` is the number of leading image bytes kept on disk; see
/// [key truncation](crate#key-truncation) for how to choose it.
///
/// Operations live on the [`PreimagesDbRead`] and [`PreimagesDbWrite`] traits,
/// which must be in scope to call them.
pub struct PreimagesDbRW<const N: usize = DEFAULT_KEY_LEN>
where
    KeyLen<N>: ValidKeyLen,
{
    db: DbRW<N>,
}

macro_rules! impl_handle {
    ($ty:ident, $inner:ident, $access:literal) => {
        impl<const N: usize> $ty<N>
        where
            KeyLen<N>: ValidKeyLen,
        {
            /// Number of leading image bytes stored as the on-disk key.
            pub const KEY_LEN: usize = N;

            /// Whether keys are stored truncated, i.e. whether `N < 32`.
            pub const IS_TRUNCATED: bool = N < FULL_KEY_LEN;

            #[doc = concat!("Opens the existing database at `path` for ", $access, ".")]
            ///
            /// The stored configuration — key length, bucket layout and index
            /// map size — is read back from the database, so none of it is
            /// passed in. `N` must be the key length the database was created
            /// with, or this fails with [`Error::KeyLenMismatch`].
            ///
            /// Fails with [`Error::NotInitialized`] if there is no database at
            /// `path`; use [`open_or_create`](Self::open_or_create) to make
            /// one.
            #[inline]
            pub fn open(path: impl AsRef<Path>) -> Result<Self> {
                Ok(Self {
                    db: $inner::open(path)?,
                })
            }

            /// Creates the database at `path` with `options`, or opens the one
            /// already there and requires its configuration to match.
            ///
            /// A mismatch fails with [`Error::KeyLenMismatch`] or
            /// [`Error::BucketsMismatch`]. An unusable bucket layout fails
            /// with [`Error::BucketTooSmall`] or [`Error::TooManyBuckets`];
            /// see [`Options::bucket`].
            #[inline]
            pub fn open_or_create(path: impl AsRef<Path>, options: &Options) -> Result<Self> {
                Ok(Self {
                    db: $inner::open_or_create(path, &options.to_bytesklad())?,
                })
            }

            /// Record sizes of this database's value buckets, in tag order.
            ///
            /// See [`Options::bucket`] for what a bucket buys.
            #[inline]
            #[must_use]
            pub fn buckets(&self) -> Vec<usize> {
                self.db.buckets()
            }

            /// The directory this database lives in.
            #[inline]
            #[must_use]
            pub fn path(&self) -> &Path {
                self.db.path()
            }
        }

        impl<const N: usize> std::fmt::Debug for $ty<N>
        where
            KeyLen<N>: ValidKeyLen,
        {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let Self { db } = self;
                f.debug_struct(stringify!($ty))
                    .field("path", &db.path())
                    .field("key_len", &N)
                    .field("buckets", &db.buckets())
                    .finish_non_exhaustive()
            }
        }
    };
}

impl_handle!(PreimagesDbRO, DbRO, "reading");
impl_handle!(PreimagesDbRW, DbRW, "reading and writing");

/// Read access to a keccak256 preimage database.
///
/// Entries are ordered by image, which for a [`B256`] is both lexicographic
/// and big-endian numeric order.
///
/// # Truncated keys
///
/// When the implementor stores truncated keys (`N < 32`), the index matches on
/// the first `N` bytes alone, so every answer here is confirmed against the
/// preimage before it is handed back — an entry is returned only once it has
/// hashed to the image it is offered under. No lookup can return a wrong
/// answer at any `N`. See [key truncation](crate#key-truncation) for what
/// truncation does still cost.
///
/// The same hash doubles as an integrity check: a stored preimage that does
/// not hash to its own key fails the lookup with [`Error::Corrupt`].
#[auto_impl(&, &mut, Arc, Rc, Box)]
pub trait PreimagesDbRead {
    /// Returns the preimage stored under `image`, or `None` if it is absent.
    ///
    /// With truncated keys the index match is only a candidate, so it is
    /// hashed back before it is returned: an absent `image` sharing its first
    /// `N` bytes with a stored one gives `None`, not that other entry's
    /// preimage. Costs one keccak256 per hit.
    fn get(&self, image: &B256) -> Result<Option<Bytes>>;

    /// Returns whether `image` is present.
    ///
    /// Confirming a hit means reading its preimage and hashing it, so with
    /// truncated keys this is [`get`](Self::get) without the copy out rather
    /// than an index-only probe. Only at `N == 32` does it stay off the store.
    fn contains(&self, image: &B256) -> Result<bool>;

    /// Returns the number of entries in the database.
    fn len(&self) -> Result<usize>;

    /// Returns whether the database holds no entries.
    #[inline]
    fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Returns the entry with the smallest image, or `None` if the database is
    /// empty.
    fn first(&self) -> Result<Option<(B256, Bytes)>>;

    /// Returns the entry with the largest image, or `None` if the database is
    /// empty.
    fn last(&self) -> Result<Option<(B256, Bytes)>>;

    /// Returns the entry with the largest image less than or equal to `image`,
    /// or `None` if every stored image is greater.
    fn nearest_lower(&self, image: &B256) -> Result<Option<(B256, Bytes)>>;

    /// Returns the entry with the smallest image greater than or equal to
    /// `image`, or `None` if every stored image is smaller.
    fn nearest_upper(&self, image: &B256) -> Result<Option<(B256, Bytes)>>;
}

/// Write access to a keccak256 preimage database.
///
/// The database is insert-only: an entry is never overwritten and never
/// removed.
///
/// # Truncated keys
///
/// This is the side of a truncated key that re-hashing cannot repair. Two
/// stored images sharing their first `N` bytes cannot both have a key, so the
/// second insert is reported as already present and its preimage is dropped;
/// reads then report that image absent rather than wrong. Debug builds catch
/// it. See [key truncation](crate#key-truncation) for the odds.
#[auto_impl(&, &mut, Arc, Rc, Box)]
pub trait PreimagesDbWrite: PreimagesDbRead {
    /// Inserts one entry, returning `false` if `image` was already present.
    ///
    /// Durable on return. For more than a handful of entries prefer
    /// [`insert_batch`](Self::insert_batch), which flushes once for the whole
    /// batch instead of once per entry.
    ///
    /// `image` is trusted to be `keccak256(preimage)`; that is only checked in
    /// debug builds.
    fn insert(&self, image: &B256, preimage: &[u8]) -> Result<bool>;

    /// Inserts many entries, returning how many were new.
    ///
    /// Images already present, in the database or earlier in the batch, are
    /// skipped. The whole batch becomes durable with a single flush, and on
    /// error nothing is committed.
    ///
    /// Each `image` is trusted to be `keccak256(preimage)`; that is only
    /// checked in debug builds.
    ///
    /// `entries` must not write to this database while it is being drained:
    /// an insert from within it fails with [`Error::NestedBatch`].
    fn insert_batch<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a B256, &'a [u8])>,
    ) -> Result<usize>;

    /// Inserts one preimage, hashing it to derive its image.
    #[inline]
    fn insert_preimage(&self, preimage: &[u8]) -> Result<bool> {
        self.insert(&keccak256(preimage), preimage)
    }

    /// Inserts many preimages, hashing each to derive its image.
    ///
    /// Unlike [`insert_batch`](Self::insert_batch) this buffers the batch, so
    /// prefer `insert_batch` when the images are already at hand.
    #[inline]
    fn insert_preimages<'a>(&self, preimages: impl IntoIterator<Item = &'a [u8]>) -> Result<usize> {
        let preimages = Vec::from_iter(preimages);
        let images = Vec::from_iter(preimages.iter().map(keccak256));
        self.insert_batch(images.iter().zip(preimages))
    }
}

/// Recovers the full image of a stored entry.
///
/// A truncated key cannot carry the whole image, but the preimage can: it
/// hashes back to it. At `N == 32` the key already *is* the image, so this
/// const-folds to a copy and no hashing happens.
///
/// The hash must at least agree with the key it was stored under. One that
/// does not was never written by an insert given a true image: the store and
/// the index have come apart, and the entry is reported as corrupt rather
/// than as absent.
#[inline]
fn to_image<const N: usize>(key: &[u8; N], preimage: &[u8]) -> Result<B256> {
    if N == FULL_KEY_LEN {
        return Ok(B256::from_slice(key));
    }
    let image = keccak256(preimage);
    if image[..N] != key[..] {
        return Err(Error::Corrupt {
            file: "store",
            reason: "preimage does not hash to the key it is stored under",
        });
    }
    Ok(image)
}

#[inline]
fn to_entry<const N: usize>((key, preimage): ([u8; N], Vec<u8>)) -> Result<(B256, Bytes)> {
    Ok((to_image::<N>(&key, &preimage)?, Bytes::from(preimage)))
}

/// Whether `preimage`, found under the prefix of `image`, really is a preimage
/// of it.
///
/// A truncated key matches on `N` bytes, so a hit off the index is only a
/// candidate until the preimage stored beside it hashes back to the image that
/// was asked for. At `N == 32` the key already is the image, so this folds to
/// `true` at monomorphization and no hashing happens.
#[inline]
fn confirms<const N: usize>(image: &B256, preimage: &[u8]) -> Result<bool>
where
    KeyLen<N>: ValidKeyLen,
{
    Ok(N == FULL_KEY_LEN || to_image(prefix::<N>(image), preimage)? == *image)
}

/// Panics in debug builds if the caller's `image` is not `keccak256(preimage)`,
/// which is the one thing an insert takes on trust.
#[inline]
fn debug_check_image(image: &B256, preimage: &[u8]) {
    debug_assert_eq!(
        keccak256(preimage),
        *image,
        "image is not the keccak256 of the preimage inserted under it"
    );
}

/// The largest `N`-byte prefix below `prefix`, or `None` if it is all zeroes.
#[inline]
fn decrement<const N: usize>(mut prefix: [u8; N]) -> Option<[u8; N]> {
    for byte in prefix.iter_mut().rev() {
        let (next, borrow) = byte.overflowing_sub(1);
        *byte = next;
        if !borrow {
            return Some(prefix);
        }
    }
    None
}

/// The smallest `N`-byte prefix above `prefix`, or `None` if it is all ones.
#[inline]
fn increment<const N: usize>(mut prefix: [u8; N]) -> Option<[u8; N]> {
    for byte in prefix.iter_mut().rev() {
        let (next, carry) = byte.overflowing_add(1);
        *byte = next;
        if !carry {
            return Some(prefix);
        }
    }
    None
}

macro_rules! impl_preimages_db_read {
    ($ty:ident) => {
        impl<const N: usize> PreimagesDbRead for $ty<N>
        where
            KeyLen<N>: ValidKeyLen,
        {
            #[inline]
            fn get(&self, image: &B256) -> Result<Option<Bytes>> {
                let Some(preimage) = self.db.get(prefix(image))? else {
                    return Ok(None);
                };
                if !confirms::<N>(image, &preimage)? {
                    return Ok(None);
                }
                Ok(Some(Bytes::from(preimage)))
            }

            #[inline]
            fn contains(&self, image: &B256) -> Result<bool> {
                // Confirming a hit means reading the preimage, so a truncated
                // key has no index-only path left. At `N == 32` there is
                // nothing to confirm and this folds back to the bare probe.
                if N == FULL_KEY_LEN {
                    self.db.contains(prefix(image))
                } else {
                    match self.db.get(prefix(image))? {
                        Some(preimage) => confirms::<N>(image, &preimage),
                        None => Ok(false),
                    }
                }
            }

            #[inline]
            fn len(&self) -> Result<usize> {
                self.db.len()
            }

            #[inline]
            fn first(&self) -> Result<Option<(B256, Bytes)>> {
                self.db.first()?.map(to_entry).transpose()
            }

            #[inline]
            fn last(&self) -> Result<Option<(B256, Bytes)>> {
                self.db.last()?.map(to_entry).transpose()
            }

            fn nearest_lower(&self, image: &B256) -> Result<Option<(B256, Bytes)>> {
                let Some(entry) = self.db.nearest_lower(prefix(image))? else {
                    return Ok(None);
                };
                let entry = to_entry(entry)?;

                // The match is the answer unless its key tied with the query
                // prefix and its full image overshot. A tie needs the query to
                // fall in the same 2^-8N slice as a stored image, so the early
                // return is what happens essentially always.
                if N == FULL_KEY_LEN || entry.0 <= *image {
                    return Ok(Some(entry));
                }

                // The whole prefix sits above the query, so the answer is the
                // last entry of whatever prefix precedes it.
                let Some(lower) = decrement(*prefix(image)) else {
                    return Ok(None);
                };
                self.db.nearest_lower(&lower)?.map(to_entry).transpose()
            }

            fn nearest_upper(&self, image: &B256) -> Result<Option<(B256, Bytes)>> {
                let Some(entry) = self.db.nearest_upper(prefix(image))? else {
                    return Ok(None);
                };
                let entry = to_entry(entry)?;

                if N == FULL_KEY_LEN || entry.0 >= *image {
                    return Ok(Some(entry));
                }

                let Some(upper) = increment(*prefix(image)) else {
                    return Ok(None);
                };
                self.db.nearest_upper(&upper)?.map(to_entry).transpose()
            }
        }
    };
}

impl_preimages_db_read!(PreimagesDbRO);
impl_preimages_db_read!(PreimagesDbRW);

impl<const N: usize> PreimagesDbWrite for PreimagesDbRW<N>
where
    KeyLen<N>: ValidKeyLen,
{
    #[inline]
    fn insert(&self, image: &B256, preimage: &[u8]) -> Result<bool> {
        debug_check_image(image, preimage);

        let inserted = self.db.insert(prefix(image), preimage)?;

        // A rejected insert means the prefix was taken. Either it is this same
        // entry again, which is fine, or two images collided and the preimage
        // is being silently dropped. Reads confirm their hits and so cannot
        // hand the survivor out in its place, but the loser is gone.
        if N != FULL_KEY_LEN && cfg!(debug_assertions) && !inserted {
            debug_assert_eq!(
                self.db.get(prefix(image))?.as_deref(),
                Some(preimage),
                "prefix collision: two distinct images share their first {N} bytes, so this \
                 preimage is being dropped; re-create the database with a larger N"
            );
        }

        Ok(inserted)
    }

    #[inline]
    fn insert_batch<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a B256, &'a [u8])>,
    ) -> Result<usize> {
        self.db
            .insert_batch(entries.into_iter().map(|(image, preimage)| {
                debug_check_image(image, preimage);
                (prefix(image), preimage)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increment_and_decrement_walk_by_one() {
        assert_eq!(increment([0x00, 0x00]), Some([0x00, 0x01]));
        assert_eq!(increment([0x00, 0xff]), Some([0x01, 0x00]));
        assert_eq!(decrement([0x00, 0x01]), Some([0x00, 0x00]));
        assert_eq!(decrement([0x01, 0x00]), Some([0x00, 0xff]));
    }

    /// The saturating edges, which real keccak prefixes never reach at any `N`
    /// this crate accepts, so they only ever get covered here.
    #[test]
    fn increment_and_decrement_saturate() {
        assert_eq!(increment([0xff; MIN_KEY_LEN]), None);
        assert_eq!(decrement([0x00; MIN_KEY_LEN]), None);
        assert_eq!(increment([0xff; FULL_KEY_LEN]), None);
        assert_eq!(decrement([0x00; FULL_KEY_LEN]), None);
        assert_eq!(increment([0xff, 0xff, 0xfe]), Some([0xff, 0xff, 0xff]));
        assert_eq!(decrement([0x00, 0x00, 0x01]), Some([0x00, 0x00, 0x00]));
    }

    /// Every `N` in range must satisfy the bound. The ones out of range cannot
    /// be written down here at all, since naming them would fail to compile.
    #[test]
    fn valid_key_len_covers_the_whole_permitted_range() {
        fn accepts<const N: usize>() -> usize
        where
            KeyLen<N>: ValidKeyLen,
        {
            <KeyLen<N> as ValidKeyLen>::LEN
        }

        assert_eq!(accepts::<MIN_KEY_LEN>(), MIN_KEY_LEN);
        assert_eq!(accepts::<DEFAULT_KEY_LEN>(), DEFAULT_KEY_LEN);
        assert_eq!(accepts::<FULL_KEY_LEN>(), FULL_KEY_LEN);
        assert_eq!(accepts::<{ MIN_KEY_LEN + 1 }>(), MIN_KEY_LEN + 1);
        assert_eq!(accepts::<{ FULL_KEY_LEN - 1 }>(), FULL_KEY_LEN - 1);

        const { assert!(<KeyLen<DEFAULT_KEY_LEN> as ValidKeyLen>::IS_TRUNCATED) };
        const { assert!(!<KeyLen<FULL_KEY_LEN> as ValidKeyLen>::IS_TRUNCATED) };
    }
}
