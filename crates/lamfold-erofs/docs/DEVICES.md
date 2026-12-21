# Extra devices

An EROFS volume can keep file data on devices other than the one holding its
metadata (`mkfs.erofs --blobdev`, `tarerofs` index images, nydus-style blob
layers). The superblock's device table lists them; the image alone isn't enough
to read such a file, so a caller supplies the devices. This note fixes the API
and the semantics, which follow erofs-utils' `lib/data.c` (`erofs_map_dev`) and
`lib/super.c` (`erofs_init_devices`) at `dev` 0538bc0, MIT option, and the MIT
`include/erofs_fs.h` (`struct erofs_deviceslot`, `struct erofs_inode_chunk_index`).

## The format in brief

- `feature_incompat` bit `0x8` (`DEVICE_TABLE`, the same bit as `COMPR_HEAD2`)
  turns on the superblock's `extra_devices` (offset 86) and `devt_slotoff`
  (offset 88). Without the bit the count is not read.
- The table is `extra_devices` slots of 128 bytes at `devt_slotoff * 128`, each
  a 64-byte tag (a digest or name, zero padded), `blocks`, and `uniaddr`, the
  device's first block in a unified address space. The 48-bit layout adds high
  halves of both.
- Device 0 is the main device, the one the image is opened on; extra devices are
  numbered from 1 in table order.
- An 8-byte chunk index carries a device id, masked with
  `roundup_pow_of_two(extra_devices + 1) - 1` (so the mask is 0 when there is no
  table). An id above the device count is an error. A 4-byte block address has no
  id.
- Data addressed with device id 0 on a volume with a table is looked up in the
  unified address space: The main device holds blocks `[0, blocks)`, and a device
  with a non-zero `uniaddr` holds `[uniaddr, uniaddr + blocks)`. A hit reads from
  that device at the address minus `uniaddr`; no hit means the main device. This
  applies to every data read (flat, chunked and compressed pclusters), not only
  chunks. Inline tails, inodes, directories' inline parts and the index of a
  compressed file are always on the main device.

## API

```rust
let mut fs = Erofs::open(main_source, &mut cx)?;       // opens; the table is read
for dev in fs.extra_devices() {                        // id, tag, blocks, unified start, attached
    fs.attach_device(dev.device_id, source_for(dev.tag()))?;
}
```

- `Erofs::extra_device_count()`, `Erofs::extra_devices()` (a [`DeviceInfo`] each:
  `device_id`, `tag()`, `blocks`, `unified_start_block`, `attached`) tell a caller
  what the image needs, so it can find or open the right sources by tag.
- `Erofs::attach_device(device_id, source)` gives the volume a source. It checks
  the id (`NotFound` outside `1..=count`) and that the source holds at least the
  blocks the table declares (`Corrupt` if shorter). Attaching again replaces.
- All devices are the volume's own source type `S`. A caller with different
  kinds of sources uses an enum, or windows of one slice; a concatenated
  `meta || blob` image is read by attaching windows of the same bytes at each
  device's `unified_start_block * block size`.
- `ReadPolicy::max_extra_devices` (256 by default; `0` refuses every volume with
  a table) bounds the table the reader will load: 128 bytes of source and 80 of
  memory per device, so a hostile `extra_devices` of 65535 can't allocate 5 MB
  from a 4 KiB image. The table must lie inside the main device.

## Opening without the devices

`open` succeeds without any device: The tree lists, metadata and every file
whose data is on the main device read. A read of a file whose data is on a device
that isn't attached fails with `FoldError::Unsupported("erofs: data is on an
extra device that wasn't supplied, see Erofs::extra_devices")`. It never reads as
zeros: A hole (the null chunk address) is the only thing that reads as zeros.
`FoldError` has no variant for this and is shared with the other frontends, so the
error is `Unsupported` with a fixed message and `extra_devices()` is the typed
side of it.

Reads from a device are bounded by the table: A range that ends beyond the
device's `blocks` is `Corrupt("erofs: read past the end of an extra device")`
whatever the source's length, because the unified address space puts the next
device right after.

## What a concatenated image does

`mkfs.erofs --blobdev` writes the main image and the blob separately. Their
concatenation is not readable as one device by erofs-utils: `fsck.erofs` on
`meta || blob` stops with "invalid device id 1" when it reaches data on the blob,
because the device must be supplied with `--device`. The kernel mounts a
flat-device volume differently (its `.c` is fenced here, so this isn't
verified). lamfold follows erofs-utils: A device is never inferred from the
main source's length, because that would read bytes the image never said were
data.

## Tested how

- Real images: `mkfs.erofs --blobdev` from 1.8.6, 1.9.4 and `dev`, 34 images over
  chunk sizes 4 KiB to 1 MiB, block sizes 1 KiB to 64 KiB, `-E force-chunk-indexes`,
  forced compact and extended inodes, `--fsalignblks`, and `-E dedupe`: every file
  identical to the source tree with the blob attached.
- Hand-built images (`tests/support/image_builder.rs`; no released mkfs writes
  them): two extra devices, a masked id, data in the unified space through both
  a 4-byte block map and an index with id 0, an id past the table, a chunk past
  its device, hostile tables. They are not producer output; `fsck.erofs` from
  `dev` extracts the two-device image to the bytes the tests expect.
