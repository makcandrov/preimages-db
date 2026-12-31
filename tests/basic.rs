use std::collections::BTreeMap;

use alloy_primitives::{B256, Bytes, keccak256};
use preimages_db::{
    KeyLen, Options, PreimagesDbRO, PreimagesDbRW, PreimagesDbRead, PreimagesDbWrite, Result,
    ValidKeyLen,
};
use tempfile::TempDir;

// On Windows an open writer is charged 1/512 of its index map against the
// system commit limit: 8 GiB at the default size, for every test running.
fn options() -> Options {
    Options::default().index_map_size(1 << 30)
}

fn db<const N: usize>() -> (TempDir, PreimagesDbRW<N>)
where
    KeyLen<N>: ValidKeyLen,
{
    let dir = TempDir::new().unwrap();
    let db = PreimagesDbRW::<N>::open_or_create(dir.path(), &options()).unwrap();
    (dir, db)
}

fn preimage(i: u32) -> Vec<u8> {
    i.to_be_bytes().to_vec()
}

fn image(i: u32) -> B256 {
    keccak256(preimage(i))
}

/// Every image whose first `n` bytes are distinct from all the ones kept
/// before it, so the no-collision assumption holds for a `PreimagesDb<n>`.
fn distinct_prefixes(n: usize, count: usize) -> Vec<u32> {
    let mut seen = std::collections::HashSet::new();
    (0u32..)
        .filter(|&i| seen.insert(image(i)[..n].to_vec()))
        .take(count)
        .collect()
}

#[test]
fn round_trip_full_key() -> Result<()> {
    let (_dir, db) = db::<32>();
    for i in 0..64 {
        assert!(db.insert(&image(i), &preimage(i))?);
    }
    assert_eq!(db.len()?, 64);
    for i in 0..64 {
        assert_eq!(db.get(&image(i))?.unwrap(), Bytes::from(preimage(i)));
        assert!(db.contains(&image(i))?);
    }
    assert!(db.get(&image(999))?.is_none());
    assert!(!db.contains(&image(999))?);
    Ok(())
}

#[test]
fn round_trip_truncated_key() -> Result<()> {
    let (_dir, db) = db::<20>();
    for i in 0..64 {
        assert!(db.insert(&image(i), &preimage(i))?);
    }
    for i in 0..64 {
        assert_eq!(db.get(&image(i))?.unwrap(), Bytes::from(preimage(i)));
        assert!(db.contains(&image(i))?);
    }
    assert!(db.get(&image(999))?.is_none());
    Ok(())
}

#[test]
fn insert_is_idempotent() -> Result<()> {
    let (_dir, db) = db::<20>();
    assert!(db.insert_preimage(b"hello")?);
    assert!(!db.insert_preimage(b"hello")?);
    assert_eq!(db.len()?, 1);
    assert_eq!(db.get(&keccak256("hello"))?.unwrap(), Bytes::from("hello"));
    Ok(())
}

#[test]
fn insert_preimages_batch() -> Result<()> {
    let (_dir, db) = db::<20>();
    let values: Vec<Vec<u8>> = (0..32).map(preimage).collect();
    let inserted = db.insert_preimages(values.iter().map(Vec::as_slice))?;
    assert_eq!(inserted, 32);
    assert_eq!(db.insert_preimages(values.iter().map(Vec::as_slice))?, 0);
    for i in 0..32 {
        assert_eq!(db.get(&image(i))?.unwrap(), Bytes::from(preimage(i)));
    }
    Ok(())
}

#[test]
fn empty_database() -> Result<()> {
    let (_dir, db) = db::<20>();
    assert!(db.is_empty()?);
    assert_eq!(db.len()?, 0);
    assert!(db.first()?.is_none());
    assert!(db.last()?.is_none());
    assert!(db.nearest_lower(&B256::ZERO)?.is_none());
    assert!(db.nearest_upper(&B256::ZERO)?.is_none());
    assert!(db.nearest_lower(&B256::repeat_byte(0xff))?.is_none());
    assert!(db.nearest_upper(&B256::repeat_byte(0xff))?.is_none());
    Ok(())
}

#[test]
fn reopen_read_only() -> Result<()> {
    let dir = TempDir::new().unwrap();
    {
        let db = PreimagesDbRW::<20>::open_or_create(dir.path(), &options())?;
        db.insert_preimage(b"persisted")?;
    }
    let db = PreimagesDbRO::<20>::open(dir.path())?;
    assert_eq!(db.len()?, 1);
    assert_eq!(
        db.get(&keccak256("persisted"))?.unwrap(),
        Bytes::from("persisted")
    );
    Ok(())
}

#[test]
fn declared_buckets_are_stored() -> Result<()> {
    let dir = TempDir::new().unwrap();
    let options = options().bucket(20);
    let db = PreimagesDbRW::<20>::open_or_create(dir.path(), &options)?;
    assert_eq!(db.buckets(), [32, 64, 20]);
    assert_eq!(db.path(), dir.path());
    assert_eq!(PreimagesDbRW::<20>::KEY_LEN, 20);
    const { assert!(PreimagesDbRW::<20>::IS_TRUNCATED) };
    const { assert!(!PreimagesDbRW::<32>::IS_TRUNCATED) };
    Ok(())
}

/// A value long enough to land in the variable-length bucket, and values that
/// land in each declared size bucket.
#[test]
fn values_of_every_bucket_shape() -> Result<()> {
    let (_dir, db) = db::<20>();
    for len in [0usize, 1, 20, 31, 32, 33, 64, 65, 4096] {
        let value = vec![len as u8; len];
        db.insert_preimage(&value)?;
        assert_eq!(db.get(&keccak256(&value))?.unwrap(), Bytes::from(value));
    }
    Ok(())
}

/// The heart of the truncation scheme: for a set of entries whose prefixes are
/// distinct, the truncated database must answer every ordered query exactly as
/// an untruncated one would.
fn differential<const N: usize>(entries: usize, queries: usize) -> Result<()>
where
    KeyLen<N>: ValidKeyLen,
{
    let (_dir, db) = db::<N>();

    let ids = distinct_prefixes(N, entries);
    let oracle: BTreeMap<B256, Vec<u8>> = ids.iter().map(|&i| (image(i), preimage(i))).collect();

    let images: Vec<B256> = ids.iter().map(|&i| image(i)).collect();
    let preimages: Vec<Vec<u8>> = ids.iter().map(|&i| preimage(i)).collect();
    db.insert_batch(images.iter().zip(preimages.iter().map(Vec::as_slice)))?;
    assert_eq!(db.len()?, oracle.len());

    assert_eq!(
        db.first()?.map(|(k, v)| (k, v.to_vec())),
        oracle.first_key_value().map(|(k, v)| (*k, v.clone()))
    );
    assert_eq!(
        db.last()?.map(|(k, v)| (k, v.to_vec())),
        oracle.last_key_value().map(|(k, v)| (*k, v.clone()))
    );

    let mut probes: Vec<B256> = Vec::new();
    // Exact hits, and keys sharing a stored prefix but differing below it.
    for image in oracle.keys().take(queries) {
        probes.push(*image);
        let mut below = *image;
        below[N..].fill(0x00);
        probes.push(below);
        let mut above = *image;
        above[N..].fill(0xff);
        probes.push(above);
    }
    // Keys that share no prefix with anything, plus the two extremes.
    probes.extend((0..queries as u32).map(|i| keccak256(i.to_le_bytes())));
    probes.push(B256::ZERO);
    probes.push(B256::repeat_byte(0xff));

    for probe in probes {
        let expected = oracle
            .range(..=probe)
            .next_back()
            .map(|(k, v)| (*k, v.clone()));
        assert_eq!(
            db.nearest_lower(&probe)?.map(|(k, v)| (k, v.to_vec())),
            expected,
            "nearest_lower({probe}) with N = {N}"
        );

        let expected = oracle.range(probe..).next().map(|(k, v)| (*k, v.clone()));
        assert_eq!(
            db.nearest_upper(&probe)?.map(|(k, v)| (k, v.to_vec())),
            expected,
            "nearest_upper({probe}) with N = {N}"
        );

        // Confirming the hit makes this exact for every probe, including the
        // `below`/`above` ones, which tie a stored prefix without being the
        // image that owns it.
        let expected = oracle.get(&probe).cloned();
        assert_eq!(
            db.get(&probe)?.map(|v| v.to_vec()),
            expected,
            "get({probe}) with N = {N}"
        );
        assert_eq!(
            db.contains(&probe)?,
            expected.is_some(),
            "contains({probe}) with N = {N}"
        );
    }

    Ok(())
}

#[test]
fn differential_full_key() -> Result<()> {
    differential::<32>(256, 64)
}

#[test]
fn differential_truncated() -> Result<()> {
    differential::<20>(256, 64)
}

/// The shortest key the crate accepts. The `below`/`above` probes tie a
/// stored prefix and fall on the wrong side of its image, which is exactly
/// what drives `nearest_lower` and `nearest_upper` into their second seek.
#[test]
fn differential_min_key() -> Result<()> {
    differential::<{ preimages_db::MIN_KEY_LEN }>(256, 64)
}

/// An absent image that ties a stored prefix must be reported absent, not
/// answered with the entry that happens to own that prefix.
#[test]
fn prefix_tie_is_not_a_hit() -> Result<()> {
    const N: usize = 20;
    let (_dir, db) = db::<N>();

    for i in 0..64 {
        db.insert(&image(i), &preimage(i))?;
    }

    for i in 0..64 {
        let stored = image(i);
        for tail in [0x00, 0xff] {
            let mut probe = stored;
            probe[N..].fill(tail);
            if probe == stored {
                continue;
            }

            assert_eq!(probe[..N], stored[..N]);
            assert!(db.get(&probe)?.is_none(), "get({probe}) reported a hit");
            assert!(!db.contains(&probe)?, "contains({probe}) reported a hit");
        }

        // The entry that owns the prefix is still reachable.
        assert_eq!(db.get(&stored)?.unwrap(), Bytes::from(preimage(i)));
        assert!(db.contains(&stored)?);
    }

    Ok(())
}

/// The same probes against an untruncated database, where every one of them is
/// a plain miss. Pins that the two key lengths agree.
#[test]
fn prefix_tie_is_not_a_hit_full_key() -> Result<()> {
    let (_dir, db) = db::<32>();
    db.insert(&image(1), &preimage(1))?;

    let mut probe = image(1);
    probe[20..].fill(0xff);
    assert_ne!(probe, image(1));
    assert!(db.get(&probe)?.is_none());
    assert!(!db.contains(&probe)?);
    Ok(())
}

/// A stored preimage that no longer hashes to the key it sits under must fail
/// the lookup, not pass for an absent entry.
#[test]
fn damaged_preimage_is_reported_as_corruption() -> Result<()> {
    use preimages_db::Error;

    let dir = TempDir::new().unwrap();
    {
        let db = PreimagesDbRW::<20>::open_or_create(dir.path(), &options())?;
        // One preimage per bucket shape: 32 and 64 bytes unframed, 45 framed.
        for len in [32usize, 64, 45] {
            db.insert_preimage(&vec![len as u8; len])?;
        }
    }

    for name in [
        "sized-0000000032.bucket",
        "sized-0000000064.bucket",
        "unsized.bucket",
    ] {
        let path = dir.path().join("store").join(name);
        let mut bytes = std::fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 0x01;
        std::fs::write(&path, bytes).unwrap();
    }

    let db = PreimagesDbRO::<20>::open(dir.path())?;
    for len in [32usize, 64, 45] {
        let image = keccak256(vec![len as u8; len]);
        assert!(matches!(db.get(&image), Err(Error::Corrupt { .. })));
        assert!(matches!(db.contains(&image), Err(Error::Corrupt { .. })));
        assert!(matches!(
            db.nearest_lower(&image),
            Err(Error::Corrupt { .. })
        ));
        assert!(matches!(
            db.nearest_upper(&image),
            Err(Error::Corrupt { .. })
        ));
    }
    assert!(matches!(db.first(), Err(Error::Corrupt { .. })));
    assert!(matches!(db.last(), Err(Error::Corrupt { .. })));

    // An image that is simply not there is still a plain miss.
    assert!(db.get(&image(7))?.is_none());
    assert!(!db.contains(&image(7))?);
    Ok(())
}
