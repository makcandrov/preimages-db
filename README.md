# preimages-db

An embedded, insert-only database mapping **keccak256 images to their
preimages**, ordered by image.

A thin layer over [bytesklad](https://github.com/makcandrov/bytesklad) that
exploits one fact a general key-value store cannot: **the key is a function of
the value**. Everything below follows from that.

```rust,no_run
use alloy_primitives::keccak256;
use preimages_db::{PreimagesDbRW, PreimagesDbRead, PreimagesDbWrite};

# fn main() -> preimages_db::Result<()> {
let db = PreimagesDbRW::<20>::open_or_create("./preimages", &Default::default())?;

db.insert_preimage(b"hello")?;
assert_eq!(db.get(&keccak256("hello"))?.unwrap(), b"hello"[..]);
# Ok(()) }
```

## Key truncation

Only the first `N` bytes of each image are written to disk. The rest is not
lost: the preimage sits right next to the key, and hashing it gives the image
back exactly.

```txt
    image                       stored key            recovered on read
  ┌────────────────────────┐  ┌──────────┐          ┌────────────────────────┐
  │ 3d4a8e59…98756514 (32) │→ │ 3d4a…(N) │  ······► │ keccak256(preimage)    │
  └────────────────────────┘  └──────────┘          └────────────────────────┘
```

An index entry is `N + 8` bytes plus node overhead, so `N = 20` takes ~30% off
the index — the layer that is hit randomly on every read and has to stay
resident. It costs one keccak256 per image crossing that boundary: *recovering*
it on `first`, `last`, `nearest_lower` and `nearest_upper`, and *confirming* it
on `get` and `contains`.

### Choosing `N`

Truncation is lossless only while no two images share their first `N` bytes.
Against the birthday bound, `M` entries collide with probability `M²/2^(8N+1)`:

| `N`    | bits | `M = 2^32` (4·10⁹) | `M = 2^40` (10¹²) |               |
| ------ | ---- | ------------------ | ----------------- | ------------- |
| 8      | 64   | `2^-1`             | certain           | rejected      |
| 12     | 96   | `2^-33`            | `2^-17`           | rejected      |
| **16** | 128  | `2^-65`            | `2^-49`           | `MIN_KEY_LEN` |
| **20** | 160  | `2^-97`            | `2^-81`           | the default   |
| 32     | 256  | none possible      | none possible     | untruncated   |

The floor is enforced, not advised: both handles require
`KeyLen<N>: ValidKeyLen`, a sealed marker implemented for exactly `KeyLen<16>`
through `KeyLen<32>`, so `PreimagesDbRO<12>` is not a type you can name. That
bound is the only place `N` is validated — everything else takes it for
granted, which is what makes the truncation infallible rather than a checked
`unwrap`. Generic code repeats the bound, so it is checked under `cargo check`
rather than deferred to whoever picks a concrete `N`.

Lookups match on the first `N` bytes too, so a hit off the index is only a
*candidate*: `get` and `contains` hash the stored preimage back and keep the
answer only if it is a preimage of the image that was asked for. An absent
image sharing its prefix with a stored one is therefore reported absent, at
every `N`, in release builds as much as under `cargo test`.

What `N` buys is not correctness but completeness. Two *stored* images sharing
a prefix cannot both have a key: the loser of the `insert` is reported as
already present and dropped, and is missing from every answer afterwards. That
is the one failure truncation can still cause, and the table above is the
probability of it ever happening. Debug builds catch it when it does.

### `N = 32` costs nothing

At `N = 32` the key *is* the image. The re-hashing, the confirmation and the
fallbacks below all sit behind a const-generic test, so they fold away at
monomorphization and the handle becomes a direct pass-through to bytesklad —
`contains` included, which is an index-only probe again.

## Ordered lookups

Prefix order and image order are *almost* the same relation — two images can
straddle one prefix:

```txt
                    query 0x3d4a3e70…
                          │
   ─────────┬─────────────┼──────────────┬─────────
     0x3d49 │      0x3d4a ▼              │ 0x3d4b
            │        stored 0x3d4a8e59…  │
```

The nearest lower prefix is `0x3d4a`, whose full image is *above* the query, so
the lookup steps the prefix down by one and seeks again. That second seek needs
the query to land in the same `2^-8N` slice as a stored image — never, for a
query that is itself a stored image. The common path is one seek.

## Value buckets

Ethereum preimages are overwhelmingly 32-byte storage slot keys and 64-byte
`abi.encode`d mapping preimages. Declaring a length as a *bucket* lets
bytesklad store those records unframed and recover the length from the pointer
tag, dropping the varint prefix from every one. Default is `[32, 64]`; add `20`
for account address preimages.

```rust
use preimages_db::Options;

let options = Options::new().bucket(20);
```

## Handles

| Type              | Access         | Concurrency                                    |
| ----------------- | -------------- | ---------------------------------------------- |
| [`PreimagesDbRO`] | read           | any number, in any process                     |
| [`PreimagesDbRW`] | read and write | one per path, process-wide lock; `Send + Sync` |

Operations live on the [`PreimagesDbRead`] and [`PreimagesDbWrite`] traits,
which must be in scope.

## Features

- `alloy-preimages` — implements `PreimagesProvider` for both handles and
  `PreimagesWriter` for the writer.

## License

[Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
