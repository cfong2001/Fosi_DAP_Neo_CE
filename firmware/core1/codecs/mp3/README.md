# MP3 on core 1

MPEG-1, MPEG-2 and MPEG-2.5 audio, Layers I, II and III, decoded by
libmad in fixed point. `mp3.c` is the glue, `upstream/` the library,
`UPSTREAM` the pin, licence, CVE fixes and local patches.

## Source

libmad 0.16.5 from the Tenacity project, GPL-2.0-or-later. It is
Underbit's 0.15.1b with Debian's and Fedora's patches, among them the
fixes for CVE-2017-8372, CVE-2017-8373 and CVE-2017-8374. The decoding
algorithms are 0.15.1b's.

The other candidates lose on accuracy or licence. FFmpeg's fixed-point
MP3 decoder rounds to 16 bits (it misses this port's accuracy bound by
15 dB, below). minimp3 and dr_mp3 need floating point, and core 1 has no
FPU. Helix is not GPL-compatible. libmad keeps 28 fraction bits, enough
for 24-bit output.

The build uses `FPM_64BIT` with `OPT_ACCURACY`: every product is a 64-bit
multiply, rounded to 28 fraction bits. This is plain C that core 1 and the
host compute identically, which the byte-identical emulated run needs.
`FPM_ARM` is faster on core 1 but accumulates in 64 bits and has no host
twin.

Two local patches, listed in `UPSTREAM`. 0001 makes `mad_layer_III` take
its two buffers from the caller, because core 1 has no heap. 0002
multiplies where libmad left-shifted negative Layer I and II samples,
which C leaves undefined and UBSan rejects.

## Stream rules

The output has ffmpeg's sample count, because ffmpeg is the reference
and its demuxer honours the LAME tag.

- Tags. ID3v2 tags at the start (several, with footers) are skipped, as
  are an APEv2 tag and an ID3v1 tag at the end. A file that starts as a
  WAV, AIFF, FLAC, Ogg or MP4 file is refused (`FORMAT`).
- First frame. The first frame within 64 KiB whose next two frames repeat
  its version, layer and rate, or that ends the file.
- Xing, Info, VBRI. On a Layer III first frame, a Xing or Info header
  (after the side information) or a VBRI header (32 bytes after the frame
  header) that gives a frame or byte count marks the frame as not audio.
- LAME tag. When the encoder string starts with `LAME`, `Lavf` or `Lavc`,
  output drops delay + 529 samples at the start (529 is every decoder's
  own delay) and ends padding - 529 samples before the end of the last
  counted frame.
- Frame count. The header's count is trusted unless the file is shorter
  than the header's byte count (truncated) or longer by more than 1/16,
  which ffmpeg takes for concatenated files. Otherwise, and when there is
  no header (Layers I and II, old Layer III files), open reads every
  frame header to count the frames. A stream with no frames is `FORMAT`.
- Truncation. A last frame cut short still plays, with zeros for its
  missing bytes, when its 4-byte header is whole. ffmpeg does the same.
  After an I/O error only whole frames play, then `CE_ERR_IO`.
- Damage. Every frame with the first frame's layer and rate plays as one
  frame of samples, as silence when its body does not decode. CRCs are
  ignored, as ffmpeg ignores them. Frames of another layer or rate are
  skipped. A frame whose channel count differs is duplicated or mixed
  down.
- Free format. libmad measures the rate from the distance to the next
  sync word. Open measures it once, checked against the next two frames,
  and keeps it, because a false sync word inside the audio data would
  otherwise give a wrong rate after a seek.

## Seeking

Seeks are exact: random seeks on ten vectors were checked byte for byte
against continuous decoding. The glue indexes every eighth frame's offset
as frames are read (1024 slots; the stride doubles when they fill). A seek
walks frame headers from the nearest indexed frame to the target. It
then restarts libmad early enough that the frames before the target
decode in full. These are two frames for Layer I, because the synthesis
filter remembers 16 slots and a Layer I frame has 12. They are two for
MPEG-2 Layer III, because its single granule carries the previous
frame's IMDCT overlap. They are one otherwise. For Layer III it also goes
back over as many frames as hold the bit reservoir of the first of those
frames. Samples before the target are dropped.

## Accuracy

The reference is ffmpeg's floating-point decoder for the layer (`mp3float`,
`mp2float`, `mp1float`) at 24 bits. ffmpeg uses its 16-bit fixed-point
decoders for Layers I and II by default. Those are not accurate enough to
judge a 24-bit decoder.

`min_snr_db` of a vector is the reference's RMS level in dBFS plus 114,
rounded down. The decoder's RMS error against ffmpeg must stay below
-114 dBFS, 2^-19 of full scale, or 16 LSB at 24 bits. Silence must decode
exactly. The bound rests on these facts:

- Two correct decoders differ only in rounding. Over the 37 MP3 scenarios
  with non-silent audio, the measured error is -122.6 to -135.2 dBFS (2 to
  3 LSB at 24 bits), and the SNR is 113.7 to 124.0 dB. The smallest
  margin over the floor is 9.5 dB, on the 320 kbit/s full-band sweep and
  its free-format copy.
- A 16-bit-accurate decoder fails. ffmpeg's own fixed-point MP3 decoder
  scores 85.6 dB on `l3_cbr128_44k1_js` (-98 dBFS error), 15 dB under that
  vector's floor of 101 dB. ISO/IEC 11172-4 asks a full-accuracy decoder
  for an RMS error of 2^-15/sqrt(12) (-101 dBFS). The bound is 13 dB
  tighter.
- Sample-count and alignment bugs fail. check.py counts each missing sample
  as full-scale noise. A one-sample shift of these signals scores 3 to
  11 dB.

Output is s24le, rounded to nearest and clipped. `-DMP3_PCM_BITS=16` gives
s16le. That build is checked in a scratch copy of this tree, with `bits`
set to 16 and the bound at -101 dBFS: all 42 scenarios pass on the host
and match the emulated run byte for byte. Its worst error is -108.5 dBFS,
which is the 16-bit rounding of both decoders. The harness takes one
output depth per codec, so `make check` runs the 24-bit build.

## Vectors

30 vectors make 42 scenarios, all in `vectors.json`. The Layer III
vectors (libmp3lame) are CBR at 8, 16, 24, 32, 64, 128, 160, 192 and
320 kbit/s and VBR at -q:a 2, 4 and 6. Their rates are 8, 11.025, 12,
16, 22.05, 24, 32, 44.1 and 48 kHz, mono, stereo and joint stereo. There
are also silence, a full-scale square wave, a 1000-sample file and a
transient signal whose bit reservoir reaches the MPEG-1 limit of 511
bytes. The Layer II vectors (ffmpeg's mp2) are 48 kHz stereo and
22.05 kHz mono. The Layer I vector is built by `gen_vectors.py`.

The edits are free format, truncation inside a frame and inside a header,
real tags at both ends, the Info frame removed, and a VBRI header. Four
files must fail OPEN with `FORMAT`: an empty file, noise, a bare ID3v2
tag and a WAV file. Nine seeks include a seek to the end and one on free
format. One gapless chain is a signal split into three LAME files. A
mixed chain changes layer, rate and channel count and includes a failed
open. One I/O error falls mid-stream.

## Cost

These figures are emulated, not measured. Unicorn counts instructions,
not cycles.

| Stream | Instructions per second of audio |
|---|---|
| 128 kbit/s, 44.1 kHz stereo | 28.0 M |
| 320 kbit/s, 44.1 kHz stereo | 27.9 M |
| VBR -q:a 2, 48 kHz stereo (the heaviest) | 30.7 M |
| 8 kbit/s, 8 kHz mono | 3.2 M |

About 45% of the instructions are in `synth_full`, the polyphase
synthesis. `-O2` saves under 1% for 3 KiB more code, so the build stays
at `-Os`.

The image is 67,748 bytes, 52% of the 128 KiB budget. `rq_table` (32 KiB)
is the largest part. `.bss` is 49,448 bytes. With the 12 KiB stack this
uses 60 KiB of the 120 KiB of program RAM. The deepest scenario uses
7,960 bytes of stack.

## Open issues

- Open reads the whole file when there is no usable frame count. This
  applies to Layers I and II, Layer III without a Xing, Info or VBRI
  header, and truncated files. The read is bound by core 0's storage
  speed and can outlast the PCM ring at a gapless transition on a large
  file.
- A forward seek past the frames read so far walks the headers through
  the file. The Xing table of contents is not used.
- Headerless PCM of a steady tone can pass for free-format frames. Files
  with WAV, AIFF, FLAC, Ogg or MP4 headers are refused.
- ffmpeg plays frames past the Xing count after the trimmed end. This
  decoder stops at the count.
- Load on the device is not measured. If it is too high, libmad's ARM
  assembly (`FPM_ARM`, `ASO_*`) is the next step, but the host harness
  would then need its own twin of it.
