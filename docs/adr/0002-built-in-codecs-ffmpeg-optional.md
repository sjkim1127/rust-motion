# ADR 0002: Built-in codecs; FFmpeg is optional

- Status: Superseded by [ADR 0007](0007-remove-ffmpeg-cli.md)
- Date: 2026-12-13
- Pull request: #245

## Context

Rendering to video used to start FFmpeg and FFprobe as subprocesses. Every install needed a
matching FFmpeg build, the output depended on which FFmpeg was found on the `PATH`, and the
subprocess boundary was a security surface: paths and arguments built from project files reached
another program's parser.

## Decision

The default build encodes and decodes media with code that ships in the binary: a pure-Rust H.264
encoder and decoder, MP4 muxing and demuxing, a pure-Rust AAC-LC encoder, and the platform codecs
(VideoToolbox and AudioToolbox) where they exist. FFmpeg and FFprobe are used only behind the
`ffmpeg-cli` cargo feature, which is off by default and off in the prebuilt binaries, for formats
the built-in code does not cover.

A format the build cannot handle fails with an error that names the missing capability. It is
never replaced silently by another codec.

## Consequences

- The prebuilt binaries, the Homebrew formula and the Python and npm packages need no external
  programs.
- Default builds cannot write VP9, AV1, ProRes, GIF, WebM or MKV; users who need them build with
  `--features ffmpeg-cli`. [Codec and container support](../user-guide/media-support.md) lists
  what each build does.
- Decoders for untrusted input (H.264, HEVC, MP4 and the image formats) are our own code, so they
  are fuzzed (`crates/*/fuzz`, run weekly by `extended.yml`).
