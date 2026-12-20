//! Que tipos o Rush toca: `MediaSource.isTypeSupported` e
//! `HTMLMediaElement.canPlayType`.
//!
//! O vídeo é só H.264 (perfis Baseline, Main e High, nível até 5.2) em MP4;
//! o áudio do MSE é AAC em MP4. Sem WebM, VP8/VP9, AV1, HEVC, Opus, AC-3.
//! Pelo `<audio>` comum também tocam MP3, WAV, Ogg Vorbis, FLAC e AAC cru.

/// Tipo MIME já separado: `tipo/subtipo` em minúsculas e a lista de codecs.
struct Mime {
    essence: String,
    /// `None` sem o parâmetro `codecs`.
    codecs: Option<Vec<String>>,
}

/// Lê `tipo/subtipo; nome=valor; codecs="a, b"` (valores entre aspas com `\`).
fn parse(mime: &str) -> Option<Mime> {
    let (essence, mut rest) = match mime.find(';') {
        Some(i) => (&mime[..i], &mime[i + 1..]),
        None => (mime, ""),
    };
    let essence = essence.trim().to_ascii_lowercase();
    let (t, s) = essence.split_once('/')?;
    let token = |x: &str| !x.is_empty() && !x.contains(|c: char| c.is_whitespace() || c == '"');
    if !token(t) || !token(s) {
        return None;
    }
    let mut codecs = None;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';');
        if rest.is_empty() {
            break;
        }
        let end = rest.find([';', '=']).unwrap_or(rest.len());
        let name = rest[..end].trim().to_ascii_lowercase();
        rest = &rest[end..];
        let value = if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            if let Some(q) = r.strip_prefix('"') {
                let mut v = String::new();
                let mut chars = q.char_indices();
                let mut close = q.len();
                while let Some((i, c)) = chars.next() {
                    match c {
                        '\\' => v.extend(chars.next().map(|(_, c)| c)),
                        '"' => {
                            close = i + 1;
                            break;
                        }
                        c => v.push(c),
                    }
                }
                rest = &q[close..];
                // Ignora o que sobrar até o próximo `;`.
                rest = rest.find(';').map_or("", |i| &rest[i..]);
                v
            } else {
                let e = r.find(';').unwrap_or(r.len());
                rest = &r[e..];
                r[..e].trim().to_string()
            }
        } else {
            String::new()
        };
        if name == "codecs" && codecs.is_none() {
            codecs = Some(value.split(',').map(|c| c.trim().to_string()).collect());
        }
    }
    Some(Mime { essence, codecs })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Audio,
}

fn hex2(s: &str) -> Option<u8> {
    if s.len() == 2 {
        u8::from_str_radix(s, 16).ok()
    } else {
        None
    }
}

/// `avc1.PPCCLL` (hex) ou a forma antiga `avc1.PP.LL` (decimal).
fn avc_ok(rest: &str) -> bool {
    let (profile, level) = if let Some((p, l)) = rest.split_once('.') {
        match (p.parse::<u8>(), l.parse::<u8>()) {
            (Ok(p), Ok(l)) => (p, l),
            _ => return false,
        }
    } else if rest.len() == 6 && rest.is_ascii() {
        match (hex2(&rest[0..2]), hex2(&rest[2..4]), hex2(&rest[4..6])) {
            (Some(p), Some(_), Some(l)) => (p, l),
            _ => return false,
        }
    } else {
        return false;
    };
    matches!(profile, 66 | 77 | 100) && (1..=52).contains(&level)
}

/// Codec suportado no MP4 (MSE e `<video>`).
fn mp4_codec(c: &str) -> Option<Kind> {
    let c = c.to_ascii_lowercase();
    if let Some(rest) = c.strip_prefix("avc1.").or_else(|| c.strip_prefix("avc3.")) {
        return avc_ok(rest).then_some(Kind::Video);
    }
    if c == "mp4a.40" || c == "mp4a.67" {
        return Some(Kind::Audio);
    }
    let aot = c.strip_prefix("mp4a.40.")?.parse::<u32>().ok()?;
    matches!(aot, 2 | 5 | 29).then_some(Kind::Audio)
}

/// Resposta para MP4: `Some(true)` se todos os codecs servem, `Some(false)`
/// se algum não serve, `None` sem o parâmetro `codecs`.
fn mp4_answer(m: &Mime, video_ok: bool) -> Option<bool> {
    let list = m.codecs.as_ref()?;
    Some(
        !list.is_empty()
            && list.iter().all(|c| match mp4_codec(c) {
                Some(Kind::Video) => video_ok,
                Some(Kind::Audio) => true,
                None => false,
            }),
    )
}

/// `MediaSource.isTypeSupported(mime)`.
pub fn mse_supported(mime: &str) -> bool {
    let Some(m) = parse(mime) else { return false };
    let video_ok = match m.essence.as_str() {
        "video/mp4" => true,
        "audio/mp4" => false,
        _ => return false,
    };
    mp4_answer(&m, video_ok).unwrap_or(true)
}

/// EME (`audioCapabilities`/`videoCapabilities` de
/// `requestMediaKeySystemAccess`): o tipo precisa do parâmetro `codecs` (o
/// MP4 não implica codec nenhum), todos suportados e todos do tipo da
/// capacidade. Vídeo só em `video/mp4`; áudio em `audio/mp4` ou `video/mp4`.
pub fn eme_supported(mime: &str, video: bool) -> bool {
    let Some(m) = parse(mime) else { return false };
    match (m.essence.as_str(), video) {
        ("video/mp4", _) | ("audio/mp4", false) => {}
        _ => return false,
    }
    let want = if video { Kind::Video } else { Kind::Audio };
    m.codecs
        .as_ref()
        .is_some_and(|l| !l.is_empty() && l.iter().all(|c| mp4_codec(c) == Some(want)))
}

/// `HTMLMediaElement.canPlayType(mime)`: `"probably"`, `"maybe"` ou `""`.
pub fn can_play_type(mime: &str) -> &'static str {
    let Some(m) = parse(mime) else { return "" };
    // Tipos de um codec só: sem `codecs` já dá para ter certeza.
    let single = |names: &[&str]| match &m.codecs {
        None => "probably",
        Some(l)
            if !l.is_empty()
                && l.iter()
                    .all(|c| names.contains(&c.to_ascii_lowercase().as_str())) =>
        {
            "probably"
        }
        Some(_) => "",
    };
    let multi = |names: &[&str]| match &m.codecs {
        None => "maybe",
        Some(l)
            if !l.is_empty()
                && l.iter()
                    .all(|c| names.contains(&c.to_ascii_lowercase().as_str())) =>
        {
            "probably"
        }
        Some(_) => "",
    };
    let answer = |video_ok: bool| match mp4_answer(&m, video_ok) {
        None => "maybe",
        Some(true) => "probably",
        Some(false) => "",
    };
    match m.essence.as_str() {
        "video/mp4" | "video/x-m4v" => answer(true),
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => answer(false),
        "audio/mpeg" | "audio/mp3" | "audio/x-mp3" | "audio/mpeg3" => {
            single(&["mp3", "mp4a.69", "mp4a.6b"])
        }
        "audio/aac" | "audio/x-aac" | "audio/aacp" => match &m.codecs {
            None => "probably",
            Some(l) if !l.is_empty() && l.iter().all(|c| mp4_codec(c) == Some(Kind::Audio)) => {
                "probably"
            }
            Some(_) => "",
        },
        "audio/flac" | "audio/x-flac" => single(&["flac"]),
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => multi(&["1"]),
        "audio/ogg" | "application/ogg" => multi(&["vorbis"]),
        _ => "",
    }
}
