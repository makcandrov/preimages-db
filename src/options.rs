use bytesklad::{DEFAULT_INDEX_MAP_SIZE, DEFAULT_SEGMENT_SIZE};

/// Default value buckets: the preimage lengths that dominate Ethereum state.
///
/// `32` covers storage slot keys and `64` covers `abi.encode`d mapping slot
/// preimages. See [`Options::bucket`].
pub const DEFAULT_BUCKETS: &[usize] = &[32, 64];

/// The configuration a preimage database is created with.
///
/// Passed to [`PreimagesDbRW::open_or_create`] and
/// [`PreimagesDbRO::open_or_create`], which create a database with exactly
/// this configuration when there is none at the path, and otherwise require
/// the one already there to match it. None of it is needed to open a database
/// that exists: [`PreimagesDbRW::open`] and [`PreimagesDbRO::open`] read the
/// whole configuration back from disk.
///
/// ```no_run
/// use preimages_db::{Options, PreimagesDbRW};
///
/// # fn main() -> preimages_db::Result<()> {
/// // 20-byte truncated keys, with a bucket for 20-byte preimages
/// // (account addresses) on top of the defaults.
/// let options = Options::new().bucket(20);
/// let db = PreimagesDbRW::<20>::open_or_create("./preimages", &options)?;
/// # Ok(()) }
/// ```
///
/// [`PreimagesDbRO::open`]: crate::PreimagesDbRO::open
/// [`PreimagesDbRO::open_or_create`]: crate::PreimagesDbRO::open_or_create
/// [`PreimagesDbRW::open`]: crate::PreimagesDbRW::open
/// [`PreimagesDbRW::open_or_create`]: crate::PreimagesDbRW::open_or_create
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Preimage lengths that get a dedicated bucket. See
    /// [`bucket`](Self::bucket).
    pub buckets: Vec<usize>,

    /// Cap on the size of one segment file. See
    /// [`segment_size`](Self::segment_size).
    pub segment_size: u64,

    /// Upper bound on the index's memory map. See
    /// [`index_map_size`](Self::index_map_size).
    pub index_map_size: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            buckets: DEFAULT_BUCKETS.to_vec(),
            segment_size: DEFAULT_SEGMENT_SIZE,
            index_map_size: DEFAULT_INDEX_MAP_SIZE,
        }
    }
}

impl Options {
    /// Returns the default options: [`DEFAULT_BUCKETS`],
    /// [`DEFAULT_SEGMENT_SIZE`] and [`DEFAULT_INDEX_MAP_SIZE`].
    ///
    /// [`DEFAULT_SEGMENT_SIZE`]: crate::DEFAULT_SEGMENT_SIZE
    /// [`DEFAULT_INDEX_MAP_SIZE`]: crate::DEFAULT_INDEX_MAP_SIZE
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns options with no buckets at all, so every preimage is stored
    /// length-framed in the variable-length bucket.
    #[inline]
    #[must_use]
    pub fn without_buckets() -> Self {
        Self {
            buckets: Vec::new(),
            ..Self::default()
        }
    }

    /// Declares a bucket for preimages of exactly `record_size` bytes.
    ///
    /// Preimages of that length are then stored unframed, saving the length
    /// prefix on every one of them. Worth doing for lengths that make up a
    /// large share of the data set; pointless for rare ones, which cost a
    /// directory and a segment file each. Declaring the same size twice is a
    /// no-op.
    #[inline]
    #[must_use]
    pub fn bucket(mut self, record_size: usize) -> Self {
        if !self.buckets.contains(&record_size) {
            self.buckets.push(record_size);
        }
        self
    }

    /// Declares several buckets at once, on top of whatever is already
    /// declared. See [`bucket`](Self::bucket).
    #[inline]
    #[must_use]
    pub fn with_buckets(mut self, record_sizes: impl IntoIterator<Item = usize>) -> Self {
        for record_size in record_sizes {
            self = self.bucket(record_size);
        }
        self
    }

    /// Replaces the declared buckets. See [`bucket`](Self::bucket).
    #[inline]
    #[must_use]
    pub fn buckets(mut self, record_sizes: impl IntoIterator<Item = usize>) -> Self {
        self.buckets.clear();
        self.with_buckets(record_sizes)
    }

    /// Sets the cap on the size of one segment file, defaulting to
    /// [`DEFAULT_SEGMENT_SIZE`](crate::DEFAULT_SEGMENT_SIZE).
    ///
    /// Larger segments mean fewer, bigger files; smaller ones mean
    /// finer-grained backup and replication units, and more open file
    /// descriptors. It is baked into stored pointers, so it is fixed at
    /// creation.
    #[inline]
    #[must_use]
    pub fn segment_size(mut self, bytes: u64) -> Self {
        self.segment_size = bytes;
        self
    }

    /// Sets the upper bound on the index's memory map, defaulting to
    /// [`DEFAULT_INDEX_MAP_SIZE`](crate::DEFAULT_INDEX_MAP_SIZE).
    ///
    /// This reserves address space, not disk. Unlike the other settings it is
    /// not part of the stored configuration, so it is never matched against
    /// disk and may differ between opens.
    #[inline]
    #[must_use]
    pub fn index_map_size(mut self, bytes: u64) -> Self {
        self.index_map_size = bytes;
        self
    }

    pub(crate) fn to_bytesklad(&self) -> bytesklad::Options {
        bytesklad::Options::new()
            .buckets(self.buckets.iter().copied())
            .index_map_size(self.index_map_size)
            .segment_size(self.segment_size)
    }
}
