# rust-motion-aacenc

Pure-Rust AAC-LC encoder. It needs no external program or platform audio API and produces
raw AAC access units (no ADTS) for the MP4 muxer in `rust-motion-media-container`.

* AAC-LC, long blocks only, sine window, 1024-sample frames, no TNS/PNS/LTP/SBR.
* Mono (SCE) and stereo (CPE with per-band M/S), all standard sample rates 96000 – 7350 Hz.
* Per-frame rate control towards the requested bitrate (a small bit reservoir is carried).
* No psychoacoustic model: the quantiser minimises error at a uniform step size, so the
  output is intended for soundtrack/mixdown use, not for transparent music coding.

## Licensing

All code is `MIT OR Apache-2.0` **except** `src/tables.rs`, which contains ISO/IEC 14496-3
Huffman code tables and scale-factor-band partitions transcribed verbatim from
[`symphonia-codec-aac`](https://crates.io/crates/symphonia-codec-aac) 0.5.5 and is therefore
covered by the Mozilla Public License 2.0. The crate's SPDX expression is
`(MIT OR Apache-2.0) AND MPL-2.0`.
