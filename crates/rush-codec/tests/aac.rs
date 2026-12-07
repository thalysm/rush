//! Decodificação AAC-LC de ponta a ponta.
//!
//! `tone.aac` é ADTS com um seno de 1 kHz, 44100 Hz, mono, 0,5 s:
//!
//! ```text
//! ffmpeg -f lavfi -i sine=frequency=1000:sample_rate=44100 -t 0.5 -c:a aac -b:a 64k -f adts tone.aac
//! ```

use rush_codec::AacDecoder;

const TONE: &[u8] = include_bytes!("data/tone.aac");

/// Separa os quadros ADTS: devolve o ASC de 2 bytes e as cargas cruas.
fn split_adts(mut data: &[u8]) -> ([u8; 2], Vec<&[u8]>) {
    let mut asc = None;
    let mut frames = Vec::new();
    while data.len() >= 7 {
        assert_eq!(data[0], 0xff, "sincronismo ADTS");
        assert_eq!(data[1] & 0xf0, 0xf0, "sincronismo ADTS");
        let protection_absent = data[1] & 1 == 1;
        let object_type = ((data[2] >> 6) & 0b11) + 1;
        let sfi = (data[2] >> 2) & 0b1111;
        let channels = ((data[2] & 1) << 2) | (data[3] >> 6);
        let frame_len = (((data[3] & 0b11) as usize) << 11)
            | ((data[4] as usize) << 3)
            | (data[5] as usize >> 5);
        let header = if protection_absent { 7 } else { 9 };
        asc.get_or_insert([
            (object_type << 3) | (sfi >> 1),
            ((sfi & 1) << 7) | (channels << 3),
        ]);
        frames.push(&data[header..frame_len]);
        data = &data[frame_len..];
    }
    (asc.expect("ao menos um quadro"), frames)
}

#[test]
fn decodes_sine() {
    let (asc, frames) = split_adts(TONE);
    let mut dec = AacDecoder::new(&asc, 0, 0).expect("AacDecoder::new");
    assert_eq!(dec.sample_rate(), 44100);
    assert_eq!(dec.channels(), 1);

    let mut pcm = Vec::new();
    for f in &frames {
        pcm.extend(dec.decode(f).expect("decode"));
    }
    assert_eq!(dec.sample_rate(), 44100);
    assert_eq!(dec.channels(), 1);
    // 0,5 s = 22050 amostras, mais o atraso de 1024 do codificador (que o
    // contêiner normalmente descarta), arredondado para quadros de 1024.
    let expected = 22050 + 1024;
    assert!(
        pcm.len().abs_diff(expected) <= 1024,
        "{} amostras, esperava ~{expected}",
        pcm.len()
    );

    // Frequência pelos cruzamentos de zero no trecho do meio.
    let mid = &pcm[4096..4096 + 11025];
    let crossings = mid
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    let freq = crossings as f64 / 2.0 / (mid.len() as f64 / 44100.0);
    assert!((950.0..1050.0).contains(&freq), "frequência {freq:.0} Hz");
    let peak = mid.iter().fold(0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.05 && peak <= 1.0, "pico {peak}");

    // Depois de um reset, decodifica de novo do começo.
    dec.reset();
    let again = dec.decode(frames[3]).unwrap();
    assert_eq!(again.len(), 1024);
}
