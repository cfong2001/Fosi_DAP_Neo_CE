//! The USB audio class: its descriptors against the USB Audio Class 1.0
//! layout, its class requests, the feedback value, the ring between the
//! endpoint and the DAC, and the fade into silence.

use neo_hal_regs::fake::Recorder;
use neo_hal_regs::{Bus, usb};
use neo_usb::Speed;
use neo_usb::device::{CONFIGURATION, DEVICE, Function, STRING, Setup, Stall};
use neo_usb::otg::Usb;
use neo_usb::uac::{self, AudioRing, Controls, Fader, Flow, Pass, Playout, UsbAudio, feedback};

/// The descriptors of a configuration, each with its type and subtype.
fn walk(config: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < config.len() {
        let len = usize::from(config[at]);
        assert!(len >= 2, "a descriptor at {at} has length {len}");
        assert!(
            at + len <= config.len(),
            "the descriptor at {at} runs past the end"
        );
        out.push(&config[at..at + len]);
        at += len;
    }
    assert_eq!(at, config.len(), "the lengths do not add up to the end");
    out
}

const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const CS_INTERFACE: u8 = 0x24;
const CS_ENDPOINT: u8 = 0x25;

#[test]
fn the_configuration_adds_up_to_its_total_length() {
    for speed in [Speed::Full, Speed::High] {
        let config = uac::configuration(CONFIGURATION, speed);
        assert_eq!(config.len(), uac::TOTAL);
        assert_eq!(uac::TOTAL, 177);
        // The configuration descriptor: 9 bytes, wTotalLength the whole.
        assert_eq!(&config[..2], &[9, CONFIGURATION]);
        assert_eq!(
            u16::from_le_bytes([config[2], config[3]]) as usize,
            config.len()
        );
        assert_eq!(config[4], 2, "two interfaces");
        assert_eq!(config[5], 1, "configuration value 1");
        assert_eq!(config[7] & 0x80, 0x80, "bit 7 is always set");
        let all = walk(&config);
        assert_eq!(all.iter().map(|d| d.len()).sum::<usize>(), config.len());
    }
    // The other-speed form differs from the configuration in its type only.
    let a = uac::configuration(CONFIGURATION, Speed::Full);
    let b = uac::configuration(7, Speed::Full);
    assert_eq!(a[0], b[0]);
    assert_eq!(b[1], 7);
    assert_eq!(a[2..], b[2..]);
}

#[test]
fn the_control_interface_follows_the_class_layout() {
    let config = uac::FULL_SPEED;
    let all = walk(&config);
    // Configuration, AC interface, header, input terminal, feature unit,
    // output terminal.
    let (interface, header, input, unit, output) = (all[1], all[2], all[3], all[4], all[5]);
    assert_eq!(interface, &[9, INTERFACE, 0, 0, 0, 1, 1, 0, 0]);
    // The header: bcdADC 1.00, wTotalLength covers header and the three
    // that follow, one streaming interface, number 1.
    assert_eq!(&header[..3], &[9, CS_INTERFACE, 1]);
    assert_eq!(&header[3..5], &[0x00, 0x01]);
    let total = u16::from_le_bytes([header[5], header[6]]) as usize;
    assert_eq!(
        total,
        header.len() + input.len() + unit.len() + output.len()
    );
    assert_eq!(total, uac::CONTROL_TOTAL);
    assert_eq!((header[7], header[8]), (1, 1));
    // The input terminal: 12 bytes, USB streaming 0x0101, stereo.
    assert_eq!(input.len(), 12);
    assert_eq!(&input[..4], &[12, CS_INTERFACE, 2, uac::INPUT_TERMINAL]);
    assert_eq!(&input[4..6], &[0x01, 0x01]);
    assert_eq!(input[7], 2);
    assert_eq!(&input[8..10], &[0x03, 0x00]);
    // The feature unit: 7 + (channels + 1) * control size, here 10.
    let (size, channels) = (usize::from(unit[5]), 2);
    assert_eq!(unit.len(), 7 + (channels + 1) * size);
    assert_eq!(
        &unit[..5],
        &[10, CS_INTERFACE, 6, uac::FEATURE_UNIT, uac::INPUT_TERMINAL]
    );
    assert_eq!(unit[6], 0x03, "the master has mute and volume");
    assert_eq!((unit[7], unit[8]), (0, 0), "the channels have none");
    // The output terminal: headphones 0x0302, fed by the feature unit.
    assert_eq!(output.len(), 9);
    assert_eq!(&output[..4], &[9, CS_INTERFACE, 3, uac::OUTPUT_TERMINAL]);
    assert_eq!(&output[4..6], &[0x02, 0x03]);
    assert_eq!(output[7], uac::FEATURE_UNIT);
}

#[test]
fn the_streaming_interface_has_a_zero_bandwidth_alternate_and_two_formats() {
    for speed in [Speed::Full, Speed::High] {
        let config = uac::configuration(CONFIGURATION, speed);
        let all = walk(&config);
        let streaming: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|(_, d)| d[1] == INTERFACE && d[2] == uac::STREAM_INTERFACE)
            .collect();
        assert_eq!(streaming.len(), 3, "alternates 0, 1 and 2");
        for (n, (at, d)) in streaming.iter().enumerate() {
            assert_eq!(d.len(), 9);
            assert_eq!(d[3] as usize, n, "alternate setting number");
            assert_eq!(&d[5..8], &[1, 2, 0], "audio, AudioStreaming, no protocol");
            // Alternate 0 has no endpoints: no bandwidth.
            assert_eq!(d[4], if n == 0 { 0 } else { 2 });
            if n == 0 {
                continue;
            }
            let (general, format, out, cs, feedback_ep) = (
                all[at + 1],
                all[at + 2],
                all[at + 3],
                all[at + 4],
                all[at + 5],
            );
            // AS_GENERAL: linked to the input terminal, PCM.
            assert_eq!(general, &[7, CS_INTERFACE, 1, uac::INPUT_TERMINAL, 1, 1, 0]);
            // FORMAT_TYPE_I: 2 channels, subframe and resolution, two
            // discrete rates in 3 bytes each.
            let bits = if n == 1 { 16 } else { 24 };
            assert_eq!(format.len(), 8 + 3 * 2);
            assert_eq!(
                &format[..8],
                &[14, CS_INTERFACE, 2, 1, 2, bits / 8, bits, 2]
            );
            assert_eq!(&format[8..11], &[0x44, 0xAC, 0x00], "44100");
            assert_eq!(&format[11..14], &[0x80, 0xBB, 0x00], "48000");
            // The OUT endpoint: isochronous, asynchronous, the feedback
            // endpoint named, room for 49 frames.
            assert_eq!(out.len(), 9);
            assert_eq!(&out[..4], &[9, ENDPOINT, 0x02, 0x05]);
            let max = u16::from_le_bytes([out[4], out[5]]);
            assert_eq!(usize::from(max), 49 * 2 * usize::from(bits / 8));
            assert!(usize::from(max) <= 1023, "an isochronous full-speed packet");
            assert_eq!(out[6], if speed == Speed::Full { 1 } else { 4 });
            assert_eq!(out[8], 0x81, "bSynchAddress");
            // The class-specific endpoint: the sampling frequency control.
            assert_eq!(cs, &[7, CS_ENDPOINT, 1, 0x01, 0, 0, 0]);
            // The feedback endpoint: isochronous with usage feedback
            // (0x11), 3 bytes at full speed and 4 at high speed.
            assert_eq!(feedback_ep.len(), 9);
            assert_eq!(&feedback_ep[..4], &[9, ENDPOINT, 0x81, 0x11]);
            let max = u16::from_le_bytes([feedback_ep[4], feedback_ep[5]]);
            assert_eq!(max, if speed == Speed::Full { 3 } else { 4 });
            assert_eq!(feedback_ep[7], uac::REFRESH_EXPONENT);
            assert_eq!(feedback_ep[8], 0);
        }
        // Two endpoints and the largest packet of the 24-bit alternate.
        assert_eq!(all.iter().filter(|d| d[1] == ENDPOINT).count(), 4);
        assert_eq!(usize::from(uac::out_packet(24)), uac::MAX_PACKET);
    }
}

#[test]
fn the_device_and_its_strings() {
    let ring = AudioRing::new(&mut []);
    let f = UsbAudio::new(ring);
    let device = f.descriptor(DEVICE, 0, Speed::Full).unwrap();
    assert_eq!(device.len(), 18);
    assert_eq!(device[0], 18);
    assert_eq!(&device[2..4], &[0x00, 0x02], "USB 2.0");
    assert_eq!(&device[4..7], &[0, 0, 0], "the class is in the interfaces");
    assert_eq!(device[7], 64);
    assert_eq!(u16::from_le_bytes([device[8], device[9]]), uac::VENDOR);
    assert_eq!(u16::from_le_bytes([device[10], device[11]]), uac::PRODUCT);
    assert_eq!(&device[14..], &[1, 2, 3, 1]);
    assert_eq!(
        f.descriptor(CONFIGURATION, 0, Speed::Full).unwrap().len(),
        uac::TOTAL
    );
    assert!(f.descriptor(CONFIGURATION, 1, Speed::Full).is_none());
    // A full-speed device has no qualifier and no other speed.
    assert!(f.descriptor(6, 0, Speed::Full).is_none());
    assert!(f.descriptor(7, 0, Speed::Full).is_none());
    for index in 0..=3 {
        let s = f.descriptor(STRING, index, Speed::Full).unwrap();
        assert_eq!(usize::from(s[0]), s.len());
        assert_eq!(s[1], STRING);
    }
    assert!(f.descriptor(STRING, 4, Speed::Full).is_none());
}

/// A class or standard request, 8 bytes of setup and its data.
fn setup(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Setup {
    Setup {
        request_type,
        request,
        value,
        index,
        length,
    }
}

const CLASS_IN: u8 = 0xA1;
const CLASS_OUT: u8 = 0x21;
const ENDPOINT_IN: u8 = 0xA2;
const ENDPOINT_OUT: u8 = 0x22;

fn fixture() -> (Usb<Recorder>, Vec<u8>) {
    (Usb::new(Recorder::new()), vec![0u8; 4096])
}

#[test]
fn mute_and_volume_requests() {
    let (mut usb, mut buf) = fixture();
    let mut ring_bytes = vec![0u8; 64];
    let mut f = UsbAudio::new(AudioRing::new(&mut ring_bytes));
    let unit = u16::from(uac::FEATURE_UNIT) << 8;
    let mute = u16::from(uac::MUTE_CONTROL) << 8;
    let volume = u16::from(uac::VOLUME_CONTROL) << 8;
    let mut data = [0u8; 256];
    // Mute: SET_CUR 1, GET_CUR 1.
    data[0] = 1;
    assert_eq!(
        f.request(
            &mut usb,
            &setup(CLASS_OUT, uac::SET_CUR, mute, unit, 1),
            &mut data[..1]
        ),
        Ok(0)
    );
    assert!(f.controls.mute);
    assert_eq!(f.controls.gain(), 0);
    assert_eq!(
        f.request(
            &mut usb,
            &setup(CLASS_IN, uac::GET_CUR, mute, unit, 1),
            &mut data
        ),
        Ok(1)
    );
    assert_eq!(data[0], 1);
    data[0] = 0;
    f.request(
        &mut usb,
        &setup(CLASS_OUT, uac::SET_CUR, mute, unit, 1),
        &mut data[..1],
    )
    .unwrap();
    assert!(!f.controls.mute);
    // Volume: minimum, maximum and resolution, then SET_CUR and GET_CUR.
    let get = |f: &mut UsbAudio, usb: &mut Usb<Recorder>, request| {
        let mut d = [0u8; 8];
        let n = f
            .request(usb, &setup(CLASS_IN, request, volume, unit, 2), &mut d)
            .unwrap();
        assert_eq!(n, 2);
        i16::from_le_bytes([d[0], d[1]])
    };
    assert_eq!(get(&mut f, &mut usb, uac::GET_MIN), uac::VOLUME_MIN);
    assert_eq!(get(&mut f, &mut usb, uac::GET_MAX), 0);
    assert_eq!(get(&mut f, &mut usb, uac::GET_RES), uac::VOLUME_RES);
    assert_eq!(get(&mut f, &mut usb, uac::GET_CUR), 0);
    let mut d = (-10 * 256i16).to_le_bytes();
    f.request(
        &mut usb,
        &setup(CLASS_OUT, uac::SET_CUR, volume, unit, 2),
        &mut d,
    )
    .unwrap();
    assert_eq!(get(&mut f, &mut usb, uac::GET_CUR), -2560);
    // A value past the range is held to it; minus infinity stays silent.
    let mut d = (-100 * 256i16).to_le_bytes();
    f.request(
        &mut usb,
        &setup(CLASS_OUT, uac::SET_CUR, volume, unit, 2),
        &mut d,
    )
    .unwrap();
    assert_eq!(get(&mut f, &mut usb, uac::GET_CUR), uac::VOLUME_MIN);
    let mut d = i16::MIN.to_le_bytes();
    f.request(
        &mut usb,
        &setup(CLASS_OUT, uac::SET_CUR, volume, unit, 2),
        &mut d,
    )
    .unwrap();
    assert_eq!(f.controls.gain(), 0);
    // A control the unit does not have, another unit, a channel it does
    // not control, a bad length, MIN on mute: all stall.
    let stall = |f: &mut UsbAudio, usb: &mut Usb<Recorder>, s: Setup| {
        let mut d = [0u8; 8];
        f.request(usb, &s, &mut d) == Err(Stall)
    };
    assert!(stall(
        &mut f,
        &mut usb,
        setup(CLASS_IN, uac::GET_CUR, 3 << 8, unit, 2)
    ));
    assert!(stall(
        &mut f,
        &mut usb,
        setup(CLASS_IN, uac::GET_CUR, volume, 5 << 8, 2)
    ));
    assert!(stall(
        &mut f,
        &mut usb,
        setup(CLASS_IN, uac::GET_CUR, volume | 1, unit, 2)
    ));
    assert!(stall(
        &mut f,
        &mut usb,
        setup(CLASS_OUT, uac::SET_CUR, volume, unit, 3)
    ));
    assert!(stall(
        &mut f,
        &mut usb,
        setup(CLASS_IN, uac::GET_MIN, mute, unit, 1)
    ));
    assert!(stall(&mut f, &mut usb, setup(0x41, 1, 0, 0, 0)));
    let _ = &mut buf;
}

#[test]
fn the_sampling_frequency_control() {
    let (mut usb, _) = fixture();
    let mut ring_bytes = vec![0u8; 64];
    let mut f = UsbAudio::new(AudioRing::new(&mut ring_bytes));
    let value = u16::from(uac::SAMPLING_FREQ_CONTROL) << 8;
    let endpoint = u16::from(uac::OUT_ADDRESS);
    let mut d = [0u8; 8];
    // The rate before the host picks one is 48 kHz.
    assert_eq!(
        f.request(
            &mut usb,
            &setup(ENDPOINT_IN, uac::GET_CUR, value, endpoint, 3),
            &mut d
        ),
        Ok(3)
    );
    assert_eq!(&d[..3], &[0x80, 0xBB, 0x00]);
    // SET_CUR 44100, then GET_CUR returns it.
    let mut set = [0x44, 0xAC, 0x00];
    assert_eq!(
        f.request(
            &mut usb,
            &setup(ENDPOINT_OUT, uac::SET_CUR, value, endpoint, 3),
            &mut set
        ),
        Ok(0)
    );
    assert_eq!(f.rate(), 44_100);
    f.request(
        &mut usb,
        &setup(ENDPOINT_IN, uac::GET_CUR, value, endpoint, 3),
        &mut d,
    )
    .unwrap();
    assert_eq!(&d[..3], &[0x44, 0xAC, 0x00]);
    // 96 kHz is not one of the two; another endpoint or length stalls.
    let mut bad = [0x00, 0x77, 0x01];
    assert_eq!(
        f.request(
            &mut usb,
            &setup(ENDPOINT_OUT, uac::SET_CUR, value, endpoint, 3),
            &mut bad
        ),
        Err(Stall)
    );
    assert_eq!(f.rate(), 44_100);
    let mut d2 = [0u8; 8];
    assert_eq!(
        f.request(
            &mut usb,
            &setup(ENDPOINT_IN, uac::GET_CUR, value, 0x81, 3),
            &mut d2
        ),
        Err(Stall)
    );
    assert_eq!(
        f.request(
            &mut usb,
            &setup(ENDPOINT_OUT, uac::SET_CUR, value, endpoint, 2),
            &mut set[..2]
        ),
        Err(Stall)
    );
}

#[test]
fn alternate_settings_start_and_stop_the_endpoints() {
    let (mut usb, _) = fixture();
    // Room for the periodic FIFO: the core's FIFO RAM is 1024 words, the
    // shared transmit FIFO starts at 147 and is 128 deep.
    usb.bus.set(usb::GHWCFG3, 1024 << 16);
    usb.bus.set(usb::GNPTXFSIZ, 128 << 16 | 147);
    let mut ring_bytes = vec![0u8; 4096];
    let mut f = UsbAudio::new(AudioRing::new(&mut ring_bytes));
    assert!(f.configure(&mut usb, 1));
    assert!(!f.configure(&mut usb, 2), "one configuration");
    assert_eq!(f.alt(), 0);
    assert!(f.stream().is_none());
    // The periodic FIFO went after the shared one.
    assert_eq!(usb.bus.get(usb::DIEPTXF1), 16 << 16 | (147 + 128));
    let set = |f: &mut UsbAudio, usb: &mut Usb<Recorder>, alt: u16| {
        let mut d = [0u8; 8];
        f.request(usb, &setup(0x01, 11, alt, 1, 0), &mut d)
    };
    let get = |f: &mut UsbAudio, usb: &mut Usb<Recorder>, interface: u16| {
        let mut d = [0u8; 8];
        let n = f
            .request(usb, &setup(0x81, 10, 0, interface, 1), &mut d)
            .unwrap();
        assert_eq!(n, 1);
        d[0]
    };
    assert_eq!(get(&mut f, &mut usb, 1), 0);
    assert_eq!(set(&mut f, &mut usb, 2), Ok(0));
    assert_eq!(get(&mut f, &mut usb, 1), 2);
    let stream = f.stream().unwrap();
    assert_eq!((stream.bits, stream.rate), (24, 48_000));
    assert_eq!(f.take_change(), Some(Some(stream)));
    assert_eq!(f.take_change(), None, "reported once");
    // The OUT endpoint is active as isochronous (type 1) of 294 bytes.
    let ctl = usb
        .bus
        .get(neo_hal_regs::Reg::at(usb::DOEPCTL0.address() + 0x40));
    assert_eq!(ctl & 0x7FF, 294);
    assert_eq!(ctl >> 18 & 3, 1);
    assert_ne!(ctl & 1 << 15, 0, "active");
    // The feedback endpoint is IN 1 on periodic FIFO 1, isochronous.
    let fb = usb
        .bus
        .get(neo_hal_regs::Reg::at(usb::DIEPCTL0.address() + 0x20));
    assert_eq!(fb >> 22 & 0xF, 1);
    assert_eq!(fb >> 18 & 3, 1);
    // Alternate 1 is 16 bits; alternate 3 does not exist; the control
    // interface has only alternate 0; alternate 0 stops the stream.
    assert_eq!(set(&mut f, &mut usb, 1), Ok(0));
    assert_eq!(f.stream().unwrap().bits, 16);
    assert_eq!(set(&mut f, &mut usb, 3), Err(Stall));
    let mut d = [0u8; 8];
    assert_eq!(
        f.request(&mut usb, &setup(0x01, 11, 1, 0, 0), &mut d),
        Err(Stall)
    );
    assert_eq!(
        f.request(&mut usb, &setup(0x01, 11, 0, 0, 0), &mut d),
        Ok(0)
    );
    assert_eq!(set(&mut f, &mut usb, 0), Ok(0));
    assert!(f.stream().is_none());
    assert_eq!(f.take_change(), Some(None));
    let ctl = usb
        .bus
        .get(neo_hal_regs::Reg::at(usb::DOEPCTL0.address() + 0x40));
    assert_eq!(ctl & 1 << 15, 0, "no longer active");
    // A bus reset or SET_CONFIGURATION 0 ends the stream too.
    set(&mut f, &mut usb, 1).unwrap();
    f.deconfigure();
    assert!(f.stream().is_none());
}

#[test]
fn the_feedback_value_is_10_14_at_full_speed_and_16_16_at_high_speed() {
    // Full speed: samples a millisecond, 14 fraction bits.
    assert_eq!(feedback::nominal(48_000, Speed::Full), 48 << 14);
    assert_eq!(feedback::nominal(48_000, Speed::Full), 0x0C_0000);
    assert_eq!(feedback::nominal(44_100, Speed::Full), 722_534);
    assert_eq!(feedback::nominal(44_100, Speed::Full), 0x0B_0666);
    // High speed: samples a microframe, 16 fraction bits: 6.0 and 5.5125.
    assert_eq!(feedback::nominal(48_000, Speed::High), 6 << 16);
    assert_eq!(feedback::nominal(44_100, Speed::High), 361_267);
    assert_eq!(feedback::nominal(44_100, Speed::High), 0x05_8333);
    // Both mean the same rate: eight microframes make a frame.
    for rate in uac::RATES {
        let fs = feedback::per_millisecond_q16(feedback::nominal(rate, Speed::Full), Speed::Full);
        let hs = feedback::per_millisecond_q16(feedback::nominal(rate, Speed::High), Speed::High);
        let exact = u64::from(rate) * 65_536 / 1000;
        assert!(fs.abs_diff(exact) <= 2, "{rate}: {fs} vs {exact}");
        assert!(hs.abs_diff(exact) <= 8, "{rate}: {hs} vs {exact}");
    }
    // The bytes: 3 at full speed, 4 at high speed, little-endian.
    let mut out = [0xEE; 4];
    assert_eq!(feedback::encode(0x0C_0000, Speed::Full, &mut out), 3);
    assert_eq!(&out[..3], &[0x00, 0x00, 0x0C]);
    assert_eq!(feedback::encode(0x06_0000, Speed::High, &mut out), 4);
    assert_eq!(out, [0x00, 0x00, 0x06, 0x00]);
    // A ring at its target asks for the nominal rate; one above it asks
    // for less and one below it for more, each within a frame a ms.
    let target = 288;
    let at = feedback::value(48_000, Speed::Full, target, target);
    assert_eq!(at, feedback::nominal(48_000, Speed::Full));
    let high = feedback::value(48_000, Speed::Full, target + 100, target);
    let low = feedback::value(48_000, Speed::Full, target - 100, target);
    assert!(high < at && at < low);
    let one = 1 << 14;
    assert!(feedback::value(48_000, Speed::Full, 100_000, target) >= at - one);
    assert!(feedback::value(48_000, Speed::Full, 0, target) <= at + one);
    assert_eq!(feedback::value(48_000, Speed::Full, 0, 0), at);
    // 100 frames over the target is 100/1024 of a frame a millisecond less.
    let step = (at - high) as f64 / f64::from(one);
    assert!((step - 100.0 / 1024.0).abs() < 0.001, "{step}");
    // High speed moves by an eighth as much a microframe.
    let hs_at = feedback::value(48_000, Speed::High, target, target);
    let hs_low = feedback::value(48_000, Speed::High, target - 100, target);
    assert!(f64::from(hs_low - hs_at) / 65_536.0 * 8.0 - step < 0.001);
    // The largest value is under 49 samples, the largest packet.
    assert!(feedback::value(48_000, Speed::Full, 0, 100_000) <= 49 << 14);
}

#[test]
fn the_feedback_endpoint_sends_a_value_every_refresh() {
    let (mut usb, _) = fixture();
    usb.bus.set(usb::GHWCFG3, 1024 << 16);
    usb.bus.set(usb::GNPTXFSIZ, 128 << 16 | 147);
    usb.bus.set(usb::DTXFSTS1, 16);
    let mut ring_bytes = vec![0u8; 6 * 1000];
    let mut f = UsbAudio::new(AudioRing::new(&mut ring_bytes));
    f.configure(&mut usb, 1);
    let mut d = [0u8; 8];
    f.request(&mut usb, &setup(0x01, 11, 2, 1, 0), &mut d)
        .unwrap();
    // The first new frame sends one, for the frame after it.
    f.frame(&mut usb, 100);
    assert_eq!(f.counters.feedback, 1);
    let bytes = f.in_data(uac::FEEDBACK_EP).to_vec();
    assert_eq!(bytes.len(), 4, "the default speed is high");
    let value = u32::from_le_bytes(bytes.clone().try_into().unwrap());
    assert_eq!(
        value,
        feedback::nominal(48_000, Speed::High) + ((288 * 64) >> 3)
    );
    // 101 is odd: the odd-frame bit (29) went into DIEPCTL1.
    let ctl = usb
        .bus
        .get(neo_hal_regs::Reg::at(usb::DIEPCTL0.address() + 0x20));
    assert_ne!(ctl & 1 << 29, 0);
    assert_ne!(ctl & 1 << 31, 0, "enabled");
    // Seven more frames send nothing; the eighth does.
    for frame in 101..108 {
        f.frame(&mut usb, frame);
    }
    assert_eq!(f.counters.feedback, 1);
    f.frame(&mut usb, 108);
    assert_eq!(f.counters.feedback, 2);
    // The OUT endpoint was armed for each frame, by parity.
    let ctl = usb
        .bus
        .get(neo_hal_regs::Reg::at(usb::DOEPCTL0.address() + 0x40));
    assert_ne!(ctl & 1 << 28, 0, "108 is even");
    assert_ne!(ctl & 1 << 31, 0);
}

#[test]
fn a_packet_goes_into_the_ring_and_a_gap_counts_missed_frames() {
    let (mut usb, _) = fixture();
    let mut ring_bytes = vec![0u8; 6 * 1000];
    let mut f = UsbAudio::new(AudioRing::new(&mut ring_bytes));
    f.configure(&mut usb, 1);
    let mut d = [0u8; 8];
    f.request(&mut usb, &setup(0x01, 11, 2, 1, 0), &mut d)
        .unwrap();
    let packet = f.out_buffer(uac::OUT_EP);
    for (i, b) in packet[..288].iter_mut().enumerate() {
        *b = i as u8;
    }
    usb.bus.set(usb::DSTS, 10 << 8);
    f.received(&mut usb, uac::OUT_EP, 288);
    assert_eq!(f.ring.frames(), 48);
    usb.bus.set(usb::DSTS, 11 << 8);
    f.received(&mut usb, uac::OUT_EP, 288);
    assert_eq!(f.counters.missed, 0);
    // Frame 14 follows 11: frames 12 and 13 brought nothing.
    usb.bus.set(usb::DSTS, 14 << 8);
    f.received(&mut usb, uac::OUT_EP, 288);
    assert_eq!(f.counters.missed, 2);
    // A packet that is not whole frames counts as bad, its frames kept.
    usb.bus.set(usb::DSTS, 15 << 8);
    f.received(&mut usb, uac::OUT_EP, 290);
    assert_eq!(f.counters.bad, 1);
    assert_eq!(f.ring.frames(), 4 * 48);
    // A zero-length packet is nothing.
    f.received(&mut usb, uac::OUT_EP, 0);
    assert_eq!(f.counters.packets, 4);
    let mut out = vec![0u8; 288];
    assert_eq!(f.ring.pop(&mut out), 48);
    assert_eq!(&out[..288], &f.out_buffer(uac::OUT_EP)[..288]);
}

#[test]
fn the_ring_wraps_and_counts_an_overrun_once_per_push() {
    let mut bytes = vec![0u8; 10 * 4 + 3];
    let mut ring = AudioRing::new(&mut bytes);
    ring.format(4);
    assert_eq!(ring.capacity(), 10);
    let frames: Vec<u8> = (0..24u8).collect();
    assert_eq!(ring.push(&frames), 6);
    let mut out = [0u8; 16];
    assert_eq!(ring.pop(&mut out), 4);
    assert_eq!(&out[..], &frames[..16]);
    // Wraps: 2 held, 8 free; push 8 frames and all fit.
    let more: Vec<u8> = (100..132u8).collect();
    assert_eq!(ring.push(&more), 8);
    assert_eq!(ring.overruns, 0);
    assert_eq!((ring.frames(), ring.free()), (10, 0));
    // Full: the new frames are dropped, one overrun for the call.
    assert_eq!(ring.push(&frames), 0);
    assert_eq!(ring.overruns, 1);
    assert_eq!(ring.push(&frames[..8]), 0);
    assert_eq!(ring.overruns, 2);
    // The oldest data is intact and in order across the wrap.
    let mut all = [0u8; 40];
    assert_eq!(ring.pop(&mut all), 10);
    assert_eq!(&all[..8], &frames[16..24]);
    assert_eq!(&all[8..], &more[..]);
    // A push that partly fits keeps what fits and counts once.
    assert_eq!(ring.push(&[7u8; 4 * 12]), 10);
    assert_eq!(ring.overruns, 3);
    // A partial frame is dropped without counting.
    ring.clear();
    assert_eq!(ring.push(&[1, 2, 3, 4, 5, 6]), 1);
    assert_eq!(ring.overruns, 3);
}

#[test]
fn an_empty_ring_gives_zeros_and_one_underrun_per_episode() {
    let mut bytes = vec![0u8; 8 * 4];
    let mut ring = AudioRing::new(&mut bytes);
    ring.format(4);
    ring.push(&[9u8; 8]);
    let mut out = [0xAAu8; 16];
    // Two real frames and two of silence: one underrun.
    assert_eq!(ring.pop_or_silence(&mut out), 2);
    assert_eq!(&out[..8], &[9u8; 8]);
    assert_eq!(&out[8..], &[0u8; 8]);
    assert_eq!(ring.underruns, 1);
    // Still empty: the same episode.
    let mut out = [0xAAu8; 16];
    assert_eq!(ring.pop_or_silence(&mut out), 0);
    assert_eq!(out, [0u8; 16]);
    assert_eq!(ring.underruns, 1);
    // A call the ring can fill whole ends the episode; the next is new.
    ring.push(&[1u8; 16]);
    assert_eq!(ring.pop_or_silence(&mut out), 4);
    assert_eq!(ring.underruns, 1);
    assert_eq!(ring.pop_or_silence(&mut out), 0);
    assert_eq!(ring.underruns, 2);
    // An empty request is not a shortfall.
    let mut none = [0u8; 0];
    ring.recover();
    assert_eq!(ring.pop_or_silence(&mut none), 0);
    assert_eq!(ring.underruns, 2);
}

#[test]
fn the_volume_table_follows_decibels() {
    assert_eq!(uac::gain_q16(0), 65_536);
    assert_eq!(uac::gain_q16(100), 65_536, "above 0 dB is 0 dB");
    assert_eq!(uac::gain_q16(i16::MIN), 0);
    for db in [-1.0f64, -3.0, -6.0, -10.5, -20.0, -40.0, -59.5, -60.0] {
        let want = 10f64.powf(db / 20.0) * 65_536.0;
        let got = f64::from(uac::gain_q16((db * 256.0) as i16));
        assert!(
            (got - want).abs() <= 0.002 * want + 1.0,
            "{db} dB: {got} vs {want}"
        );
    }
    // Monotonic over the whole range.
    let mut last = u32::MAX;
    for v in (uac::VOLUME_MIN..=0).rev() {
        let g = uac::gain_q16(v);
        assert!(g <= last);
        last = g;
    }
    let muted = Controls {
        mute: true,
        volume: 0,
    };
    assert_eq!(muted.gain(), 0);
}

/// 24-bit stereo frames of a sine, packed in 3 bytes.
fn sine24(frames: usize, amplitude: f64, hz: f64, rate: f64) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..frames {
        let v = (amplitude * (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin()) as i32;
        for _ in 0..2 {
            out.extend_from_slice(&v.to_le_bytes()[..3]);
        }
    }
    out
}

fn samples24(pcm: &[u8]) -> Vec<i32> {
    pcm.chunks_exact(3)
        .map(|s| i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8)
        .collect()
}

/// The largest jump between neighbouring samples of one channel.
fn largest_step(pcm: &[u8]) -> i32 {
    let left: Vec<i32> = samples24(pcm).into_iter().step_by(2).collect();
    left.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .max()
        .unwrap_or(0)
}

#[test]
fn a_mute_and_an_unmute_ramp_without_a_step() {
    const AMP: f64 = 6_000_000.0;
    let rate = 48_000.0;
    let sine = sine24(4800, AMP, 1000.0, rate);
    // Without the ramp a mute is a step of the sample's size; with it the
    // steps stay near the sine's own slope plus the ramp's 1/64.
    let own = largest_step(&sine);
    let mut fader = Fader::new();
    fader.set_target(1 << 16);
    let mut pcm = sine.clone();
    fader.apply(&mut pcm, 24);
    assert!(fader.settled());
    // Mute in the middle of the stream, then unmute.
    let mut tail = sine24(960, AMP, 1000.0, rate);
    fader.set_target(0);
    fader.apply(&mut tail, 24);
    assert!(fader.settled());
    assert!(samples24(&tail[tail.len() - 60..]).iter().all(|&s| s == 0));
    let bound = own + (AMP / f64::from(uac::RAMP_FRAMES)) as i32 + 1;
    assert!(
        largest_step(&tail) <= bound,
        "{} > {bound}",
        largest_step(&tail)
    );
    assert!(
        largest_step(&tail) < (AMP / 4.0) as i32,
        "a hard cut would be {AMP}"
    );
    let mut back = sine24(960, AMP, 1000.0, rate);
    fader.set_target(1 << 16);
    fader.apply(&mut back, 24);
    assert!(largest_step(&back) <= bound);
    assert!(fader.settled());
    // 16-bit samples scale the same way.
    let mut sixteen: Vec<u8> = Vec::new();
    for _ in 0..128 {
        sixteen.extend_from_slice(&20_000i16.to_le_bytes());
        sixteen.extend_from_slice(&(-20_000i16).to_le_bytes());
    }
    let mut half = Fader::new();
    half.set_target(1 << 15);
    half.apply(&mut sixteen, 16);
    let last = &sixteen[sixteen.len() - 4..];
    assert_eq!(i16::from_le_bytes([last[0], last[1]]), 10_000);
    assert_eq!(i16::from_le_bytes([last[2], last[3]]), -10_000);
}

fn pass(room: usize, staged: usize, controls: Controls) -> Pass {
    Pass {
        bits: 24,
        rate: 48_000,
        controls,
        room,
        staged,
    }
}

#[test]
fn an_underrun_fades_out_into_zeros_and_returns_after_a_refill() {
    const AMP: f64 = 6_000_000.0;
    let mut bytes = vec![0u8; 6 * 4800];
    let mut ring = AudioRing::new(&mut bytes);
    ring.format(6);
    let mut play = Playout::new();
    let mut sink: Vec<u8> = Vec::new();
    let mut out = vec![0u8; 6 * 48];
    let mut source = sine24(48 * 400, AMP, 1000.0, 48_000.0).into_iter();
    let mut feed = |ring: &mut AudioRing<'_>, ms: usize| {
        let chunk: Vec<u8> = source.by_ref().take(288 * ms).collect();
        ring.push(&chunk);
    };
    let controls = Controls::DEFAULT;
    // Nothing is sent while the ring primes (6 ms).
    feed(&mut ring, 5);
    assert_eq!(
        play.pass(&mut ring, &pass(48, 0, controls), &mut out, |_| {}),
        0
    );
    assert_eq!(play.flow, Flow::Priming);
    feed(&mut ring, 1);
    // Playing: a millisecond a pass in, a millisecond out and one in.
    let mut staged = 0;
    for _ in 0..20 {
        let n = play.pass(&mut ring, &pass(48, staged, controls), &mut out, |_| {});
        sink.extend_from_slice(&out[..n * 6]);
        feed(&mut ring, 1);
        staged = 20 * 48;
    }
    assert_eq!(play.flow, Flow::Playing);
    assert_eq!(ring.underruns, 0);
    // The host stops sending: the ring drains below 2 ms, fades out,
    // and zeros follow.
    let before = sink.len();
    for _ in 0..12 {
        let n = play.pass(&mut ring, &pass(48, 100, controls), &mut out, |_| {});
        sink.extend_from_slice(&out[..n * 6]);
    }
    assert_eq!(play.flow, Flow::Starved);
    assert_eq!(ring.underruns, 1, "one underrun for the episode");
    assert!(play.silent_frames > 0);
    let gap = &sink[before..];
    assert!(samples24(&gap[gap.len() - 600..]).iter().all(|&s| s == 0));
    // No click anywhere: the largest step stays near the sine's slope.
    let own = largest_step(&sine24(480, AMP, 1000.0, 48_000.0));
    let bound = own + (AMP / f64::from(uac::RAMP_FRAMES)) as i32 + 1;
    assert!(
        largest_step(&sink) <= bound,
        "{} > {bound}",
        largest_step(&sink)
    );
    // The host comes back: nothing plays until the ring has 6 ms, then it
    // fades in without a step.
    let resume = sink.len();
    feed(&mut ring, 3);
    let n = play.pass(&mut ring, &pass(48, 0, controls), &mut out, |_| {});
    assert_eq!(play.flow, Flow::Starved);
    assert!(
        samples24(&out[..n * 6]).iter().all(|&s| s == 0),
        "zeros while it fills"
    );
    sink.extend_from_slice(&out[..n * 6]);
    feed(&mut ring, 4);
    for _ in 0..10 {
        let n = play.pass(&mut ring, &pass(48, 20 * 48, controls), &mut out, |_| {});
        sink.extend_from_slice(&out[..n * 6]);
        feed(&mut ring, 1);
    }
    assert_eq!(play.flow, Flow::Playing);
    assert!(sink.len() > resume);
    assert!(
        largest_step(&sink) <= bound,
        "{} > {bound}",
        largest_step(&sink)
    );
    assert_eq!(ring.underruns, 1);
    assert_eq!(ring.overruns, 0);
}

#[test]
fn the_host_mute_ramps_in_the_stream_and_the_ring_keeps_filling() {
    const AMP: f64 = 6_000_000.0;
    let mut bytes = vec![0u8; 6 * 4800];
    let mut ring = AudioRing::new(&mut bytes);
    ring.format(6);
    let mut play = Playout::new();
    let mut out = vec![0u8; 6 * 48];
    let mut source = sine24(48 * 100, AMP, 1000.0, 48_000.0).into_iter();
    let mut sink = Vec::new();
    let mut controls = Controls::DEFAULT;
    for ms in 0..60 {
        let chunk: Vec<u8> = source.by_ref().take(288).collect();
        ring.push(&chunk);
        if ms == 30 {
            controls.mute = true;
        }
        if ms == 45 {
            controls.mute = false;
        }
        let n = play.pass(&mut ring, &pass(48, 960, controls), &mut out, |_| {});
        sink.extend_from_slice(&out[..n * 6]);
    }
    let own = largest_step(&sine24(480, AMP, 1000.0, 48_000.0));
    let bound = own + (AMP / f64::from(uac::RAMP_FRAMES)) as i32 + 1;
    assert!(largest_step(&sink) <= bound);
    // The middle of the mute is silent, the ends are not.
    let frames = sink.len() / 6;
    let middle = &sink[(frames * 36 / 60) * 6..(frames * 42 / 60) * 6];
    assert!(samples24(middle).iter().all(|&s| s == 0));
    assert!(samples24(&sink).iter().any(|&s| s.abs() > 1_000_000));
    assert_eq!(ring.underruns, 0);
}

#[test]
fn the_endpoint_registers_for_isochronous_transfers() {
    use neo_hal_regs::Reg;
    let mut usb = Usb::new(Recorder::new());
    let ctl = |n: u32| Reg::at(usb::DOEPCTL0.address() + 0x20 * n);
    let tsiz = |n: u32| Reg::at(usb::DOEPTSIZ0.address() + 0x20 * n);
    usb.configure_iso_out(2, 294);
    let v = usb.bus.get(ctl(2));
    assert_eq!(v & 0x7FF, 294);
    assert_eq!(v >> 18 & 3, 1, "isochronous");
    assert_ne!(v & 1 << 27, 0, "NAKing until armed");
    assert_eq!(v & 1 << 31, 0, "not enabled yet");
    // Armed for an even frame: bit 28; for an odd frame: bit 29.
    usb.arm_iso_out(2, 100);
    let v = usb.bus.get(ctl(2));
    assert_ne!(v & 1 << 31, 0);
    assert_ne!(v & 1 << 28, 0);
    assert_eq!(usb.bus.get(tsiz(2)), 1 << 19 | 294);
    assert!(usb.receiving(2));
    // Arming again only moves the parity; the transfer size stays.
    usb.bus.write(tsiz(2), 0xDEAD);
    usb.arm_iso_out(2, 101);
    assert_eq!(usb.bus.get(tsiz(2)), 0xDEAD);
    assert_ne!(usb.bus.get(ctl(2)) & 1 << 29, 0);
    // The periodic FIFO: refused when the RAM has no room, kept when
    // already there.
    let mut usb = Usb::new(Recorder::new());
    usb.bus.set(usb::GHWCFG3, 270 << 16);
    usb.bus.set(usb::GNPTXFSIZ, 128 << 16 | 147);
    assert!(
        !usb.periodic_fifo(),
        "147 + 128 + 16 words do not fit in 270"
    );
    usb.bus.set(usb::DIEPTXF1, 32 << 16 | 275);
    assert!(usb.periodic_fifo());
    assert_eq!(usb.bus.get(usb::DIEPTXF1), 32 << 16 | 275, "left as it was");
}
