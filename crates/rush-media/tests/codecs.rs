//! `isTypeSupported` e `canPlayType`.

use rush_media::codecs::{can_play_type, mse_supported};

#[test]
fn mse_types() {
    let yes = [
        r#"video/mp4; codecs="avc1.4d401f""#,
        r#"audio/mp4; codecs="mp4a.40.2""#,
        r#"video/mp4; codecs="avc1.64002a, mp4a.40.2""#,
        r#"video/mp4;codecs="avc1.42E01E,mp4a.40.5""#,
        r#"VIDEO/MP4; CODECS="avc3.640028""#,
        r#"video/mp4; codecs=avc1.4d4020"#,
        r#"audio/mp4; codecs="mp4a.40.29""#,
        r#"audio/mp4; codecs="mp4a.67""#,
        r#"audio/mp4; codecs="mp4a.40""#,
        r#"video/mp4; codecs="avc1.66.30""#,
        r#"video/mp4; foo=bar; codecs="avc1.640034""#,
        "video/mp4",
        "audio/mp4",
        "  video/mp4  ",
    ];
    for t in yes {
        assert!(mse_supported(t), "{t}");
    }
    let no = [
        r#"video/webm; codecs="vp9""#,
        r#"video/webm; codecs="vp8, vorbis""#,
        r#"video/mp4; codecs="av01.0.05M.08""#,
        r#"video/mp4; codecs="hev1.1.6.L93.B0""#,
        r#"video/mp4; codecs="hvc1.1.6.L93.B0""#,
        r#"video/mp4; codecs="vp09.00.10.08""#,
        r#"audio/mp4; codecs="opus""#,
        r#"audio/mp4; codecs="ec-3""#,
        r#"audio/mp4; codecs="ac-3""#,
        r#"audio/mp4; codecs="flac""#,
        r#"audio/webm; codecs="opus""#,
        r#"video/mp4; codecs="avc1.64002a, opus""#,
        r#"video/mp4; codecs="avc1.4d4035""#, // nível 5.3
        r#"video/mp4; codecs="avc1.f4001f""#, // High 4:4:4
        r#"video/mp4; codecs="avc1""#,
        r#"video/mp4; codecs="""#,
        r#"audio/mp4; codecs="avc1.4d401f""#,
        r#"audio/mp4; codecs="mp4a.40.1""#,
        "video/webm",
        "audio/mpeg",
        "video",
        "",
    ];
    for t in no {
        assert!(!mse_supported(t), "{t}");
    }
}

#[test]
fn can_play() {
    let cases = [
        ("video/mp4", "maybe"),
        (r#"video/mp4; codecs="avc1.42E01E, mp4a.40.2""#, "probably"),
        (r#"video/mp4; codecs="hvc1""#, ""),
        (r#"audio/mp4; codecs="mp4a.40.2""#, "probably"),
        ("audio/x-m4a", "maybe"),
        ("audio/mpeg", "probably"),
        ("audio/mp3", "probably"),
        (r#"audio/mpeg; codecs="mp3""#, "probably"),
        ("audio/wav", "maybe"),
        (r#"audio/wav; codecs="1""#, "probably"),
        ("audio/ogg", "maybe"),
        (r#"audio/ogg; codecs="vorbis""#, "probably"),
        (r#"audio/ogg; codecs="opus""#, ""),
        ("audio/flac", "probably"),
        ("audio/aac", "probably"),
        ("video/webm", ""),
        (r#"video/webm; codecs="vp9""#, ""),
        ("video/ogg", ""),
        ("application/x-mpegurl", ""),
        ("text/html", ""),
        ("", ""),
    ];
    for (t, want) in cases {
        assert_eq!(can_play_type(t), want, "{t}");
    }
}
