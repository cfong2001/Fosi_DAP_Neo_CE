# DSD to PCM: the filters

`dsd.c` turns 1-bit DSD into 24-bit PCM with two linear-phase FIR stages.
`design_filters.py` designs them and writes the taps to `dsd_filters.h`,
which both the decoder and `gen_vectors.py` read. Re-run it (it needs
numpy) only to change the filters; `make` does not.

## Cascade

| Input | First stage | Half-band | Output | Passband |
|---|---|---|---|---|
| DSD64, 2.8224 MHz | `s1_16`, decimate by 16 | decimate by 2 | 88.2 kHz | 0 to 20 kHz |
| DSD128, 5.6448 MHz | `s1_16`, decimate by 16 | decimate by 2 | 176.4 kHz | 0 to 40 kHz |
| DSD256, 11.2896 MHz | `s1_32`, decimate by 32 | decimate by 2 | 176.4 kHz | 0 to 40 kHz |

The 48 kHz family (3.072, 6.144 and 12.288 MHz) uses the same filters and
comes out at 96, 192 and 192 kHz, with passbands scaled by 48/44.1.
DSD512 and DST-compressed DSDIFF are refused as unsupported.

The first stage only has to reject the bands that fold onto the passband
when it decimates, `k * fs/D +- fp`. What it leaves between those bands is
removed by the half-band, whose stopband starts at `fs_out - fp`. Between
`fp` and `fs_out / 2` the output is a transition band: the response falls
to -3 dB near 0.45 `fs_out` and aliasing is allowed there.

## Specification and measured response

Responses below are of the rounded taps.

| Filter | Taps | Passband | Stopband | Measured |
|---|---|---|---|---|
| `s1_16` | 95 (12 bytes of window) | 0 to 0.0070862 fs | every `k/16 +- 0.0070862` fs | passband -0.0203 to +0.0091 dB, alias bands <= -125.9 dB |
| `s1_32` | 207 (26 bytes of window) | 0 to 0.0035431 fs | every `k/32 +- 0.0035431` fs | passband -0.0172 to +0.0079 dB, alias bands <= -123.0 dB |
| `hb` | 27, 7 distinct | 0 to 0.1134 fs_in | 0.3866 to 0.5 fs_in | passband +-0.000002 dB, stopband <= -133.7 dB |

The specification is a passband within 0.03 dB peak to peak and at least
120 dB of rejection in every band that folds onto the passband. The script
picks the shortest length that meets it.

Whole cascade, 1 kHz steps:

| | Passband | Response at | Aliasing into the passband |
|---|---|---|---|
| DSD64 | 0 to 20 kHz, -0.020 to +0.009 dB | 30 kHz -0.37 dB, 40 kHz -3.6 dB, 44.1 kHz -7.3 dB | <= -125.9 dB |
| DSD128 | 0 to 40 kHz, -0.020 to +0.009 dB | 60 kHz -0.37 dB, 80 kHz -3.6 dB, 88.2 kHz -7.3 dB | <= -125.9 dB |
| DSD256 | 0 to 40 kHz, -0.017 to +0.008 dB | 60 kHz -0.33 dB, 80 kHz -3.5 dB, 88.2 kHz -7.2 dB | <= -123.0 dB |

## Design method

`s1_16` and `s1_32` are weighted least-squares fits on a dense grid: weight
1 on the passband, 3e6 on the alias bands, 1e-8 between them. Lawson
reweighting toward equiripple did not converge on this many-band problem,
and the heavy stopband weight already gives near-equiripple alias bands.
`hb` is a half-band (centre tap 1/2, even taps zero) fitted by least squares
on its passband and refined by Lawson's iteration; its stopband mirrors
the passband.

## Fixed point

- Each first-stage tap is rounded to 28 fractional bits. Table `j` holds,
  for every byte value, the sum of taps `8j` to `8j+7` with each bit as +1
  or -1, so a first-stage output is an exact int32 sum of one table entry
  per window byte (at most 1.19 * 2^28 in magnitude).
- Half-band taps are rounded to 30 fractional bits. The sum is exact in
  int64 (first-stage outputs are pre-added in pairs, still within int32).
- The only rounding is the last step: add 2^34, shift right by 35 to 24
  bits, clamp to [-2^23, 2^23 - 1]. Full-scale DSD (all ones) maps to
  2^23 before the clamp: DSD's "0 dB SACD" (50 % modulation) comes out at
  -6 dBFS. There is no gain.

## Timing and length

The decoder plays the stream as if DSD silence (0x69) came before and after
the data. It puts 32 bytes of silence per channel before the data (DSD64
and DSD128; 71 for DSD256), chosen so that output frame `f` is centred on
DSD sample `32 f` (DSD256: `64 f`): the 45 to 90 us of filter delay is
taken out and the output is time-aligned with the input. A stream plays
`floor(bytes per channel / bytes per frame)` frames, 4 bytes per frame (8
for DSD256), so it ends on an exact frame. DSF's sample count decides the
bytes (a partial last byte does not play); DSDIFF's data chunk size does.

Each output depends only on a finite window of input bytes, so SEEK
restarts the filters at the first byte of the window of the target frame
and the first frame after it equals what continuous decoding gives.

## Verification

`gen_vectors.py` models the decoder in integer arithmetic as a direct
convolution over the DSD bits (not with the lookup tables), checks every
sample against a float model with the same taps (at most 1 LSB apart), and
makes the integer model the reference the harnesses require bit-exact. It
also encodes sines with its own 5th-order sigma-delta modulator (NTF
`(1 - 1/z)^5 / D(z)`, `D` a Butterworth high-pass set to a 1.5 peak gain)
and requires the in-band SNR (30 Hz to 20 kHz, coherent FFT, no window) of
the decoded output:

| Vector | Signal | SNR | Floor |
|---|---|---|---|
| `dsd64_dsf_2ch` | -6 dBFS sines at 995.9 and 2998.5 Hz | 102.6 dB both channels | 100 dB |
| `dsd128_dsf_1ch_sine` | -6 dBFS sine at 2013.4 Hz | 133.2 dB | 130 dB |
| `dsd256_dff_1ch_sine` | -6 dBFS sine at 1001.3 Hz | 141.5 dB | 138 dB |

The modulator limits these figures, not the filters: their aliasing is at
least 123 dB down and the 24-bit output floor is near 149 dB in band.

## Load

Emulated (Unicorn counts instructions, not cycles) core-1 instructions per
second of stereo audio: DSD64 34.0 M, DSD128 67.9 M, DSD256 106.4 M. The
first stage costs three instructions per table lookup, about six lookups
per input byte, so the load grows with the DSD rate. DSD256 exceeds a
100 MHz core in instructions alone and is unlikely to play in real time.
