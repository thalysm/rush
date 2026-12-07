//! Fontes instaladas: tabela de famílias conhecidas com os arquivos de cada
//! peso/estilo (Windows, macOS e Linux) e o mapeamento das famílias
//! genéricas do CSS. Nada de varrer diretórios: só se testa a existência
//! dos arquivos da família pedida, uma vez.

use std::path::PathBuf;

use rush_gfx::family;

/// Uma face de família conhecida: peso, itálico e nomes de arquivo
/// candidatos (o primeiro que existir em algum diretório vale).
pub(crate) struct KnownFace {
    pub weight: u16,
    pub italic: bool,
    pub files: &'static [&'static str],
}

pub(crate) struct KnownFamily {
    /// Nome principal e apelidos (comparados sem caixa).
    pub names: &'static [&'static str],
    pub faces: &'static [KnownFace],
}

macro_rules! face {
    ($w:expr, $i:expr, [$($f:expr),* $(,)?]) => {
        KnownFace { weight: $w, italic: $i, files: &[$($f),*] }
    };
}

pub(crate) static FAMILIES: &[KnownFamily] = &[
    KnownFamily {
        names: &["Segoe UI"],
        faces: &[
            face!(300, false, ["segoeuil.ttf"]),
            face!(300, true, ["seguili.ttf"]),
            face!(350, false, ["segoeuisl.ttf"]),
            face!(350, true, ["seguisli.ttf"]),
            face!(400, false, ["segoeui.ttf"]),
            face!(400, true, ["segoeuii.ttf"]),
            face!(600, false, ["seguisb.ttf"]),
            face!(600, true, ["seguisbi.ttf"]),
            face!(700, false, ["segoeuib.ttf"]),
            face!(700, true, ["segoeuiz.ttf"]),
            face!(900, false, ["seguibl.ttf"]),
            face!(900, true, ["seguibli.ttf"]),
        ],
    },
    KnownFamily {
        names: &[
            "Arial",
            "Helvetica",
            "Helvetica Neue",
            "Liberation Sans",
            "Arimo",
        ],
        faces: &[
            face!(
                400,
                false,
                [
                    "arial.ttf",
                    "Arial.ttf",
                    "Helvetica.ttc",
                    "LiberationSans-Regular.ttf",
                    "Arimo-Regular.ttf"
                ]
            ),
            face!(
                400,
                true,
                [
                    "ariali.ttf",
                    "Arial Italic.ttf",
                    "LiberationSans-Italic.ttf",
                    "Arimo-Italic.ttf"
                ]
            ),
            face!(
                700,
                false,
                [
                    "arialbd.ttf",
                    "Arial Bold.ttf",
                    "LiberationSans-Bold.ttf",
                    "Arimo-Bold.ttf"
                ]
            ),
            face!(
                700,
                true,
                [
                    "arialbi.ttf",
                    "Arial Bold Italic.ttf",
                    "LiberationSans-BoldItalic.ttf",
                    "Arimo-BoldItalic.ttf"
                ]
            ),
            face!(900, false, ["ariblk.ttf", "Arial Black.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Times New Roman", "Times", "Liberation Serif", "Tinos"],
        faces: &[
            face!(
                400,
                false,
                [
                    "times.ttf",
                    "Times New Roman.ttf",
                    "LiberationSerif-Regular.ttf",
                    "Tinos-Regular.ttf"
                ]
            ),
            face!(
                400,
                true,
                [
                    "timesi.ttf",
                    "Times New Roman Italic.ttf",
                    "LiberationSerif-Italic.ttf"
                ]
            ),
            face!(
                700,
                false,
                [
                    "timesbd.ttf",
                    "Times New Roman Bold.ttf",
                    "LiberationSerif-Bold.ttf"
                ]
            ),
            face!(
                700,
                true,
                [
                    "timesbi.ttf",
                    "Times New Roman Bold Italic.ttf",
                    "LiberationSerif-BoldItalic.ttf"
                ]
            ),
        ],
    },
    KnownFamily {
        names: &["Georgia"],
        faces: &[
            face!(400, false, ["georgia.ttf", "Georgia.ttf"]),
            face!(400, true, ["georgiai.ttf", "Georgia Italic.ttf"]),
            face!(700, false, ["georgiab.ttf", "Georgia Bold.ttf"]),
            face!(700, true, ["georgiaz.ttf", "Georgia Bold Italic.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Consolas"],
        faces: &[
            face!(400, false, ["consola.ttf"]),
            face!(400, true, ["consolai.ttf"]),
            face!(700, false, ["consolab.ttf"]),
            face!(700, true, ["consolaz.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Courier New", "Courier", "Liberation Mono", "Cousine"],
        faces: &[
            face!(
                400,
                false,
                [
                    "cour.ttf",
                    "Courier New.ttf",
                    "LiberationMono-Regular.ttf",
                    "Cousine-Regular.ttf"
                ]
            ),
            face!(
                400,
                true,
                [
                    "couri.ttf",
                    "Courier New Italic.ttf",
                    "LiberationMono-Italic.ttf"
                ]
            ),
            face!(
                700,
                false,
                [
                    "courbd.ttf",
                    "Courier New Bold.ttf",
                    "LiberationMono-Bold.ttf"
                ]
            ),
            face!(
                700,
                true,
                [
                    "courbi.ttf",
                    "Courier New Bold Italic.ttf",
                    "LiberationMono-BoldItalic.ttf"
                ]
            ),
        ],
    },
    KnownFamily {
        names: &["Verdana"],
        faces: &[
            face!(400, false, ["verdana.ttf", "Verdana.ttf"]),
            face!(400, true, ["verdanai.ttf", "Verdana Italic.ttf"]),
            face!(700, false, ["verdanab.ttf", "Verdana Bold.ttf"]),
            face!(700, true, ["verdanaz.ttf", "Verdana Bold Italic.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Tahoma"],
        faces: &[
            face!(400, false, ["tahoma.ttf", "Tahoma.ttf"]),
            face!(700, false, ["tahomabd.ttf", "Tahoma Bold.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Trebuchet MS"],
        faces: &[
            face!(400, false, ["trebuc.ttf", "Trebuchet MS.ttf"]),
            face!(400, true, ["trebucit.ttf", "Trebuchet MS Italic.ttf"]),
            face!(700, false, ["trebucbd.ttf", "Trebuchet MS Bold.ttf"]),
            face!(700, true, ["trebucbi.ttf", "Trebuchet MS Bold Italic.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Calibri"],
        faces: &[
            face!(300, false, ["calibril.ttf"]),
            face!(300, true, ["calibrili.ttf"]),
            face!(400, false, ["calibri.ttf"]),
            face!(400, true, ["calibrii.ttf"]),
            face!(700, false, ["calibrib.ttf"]),
            face!(700, true, ["calibriz.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Cambria"],
        faces: &[
            face!(400, false, ["cambria.ttc"]),
            face!(400, true, ["cambriai.ttf"]),
            face!(700, false, ["cambriab.ttf"]),
            face!(700, true, ["cambriaz.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Comic Sans MS", "Comic Sans"],
        faces: &[
            face!(400, false, ["comic.ttf", "Comic Sans MS.ttf"]),
            face!(400, true, ["comici.ttf"]),
            face!(700, false, ["comicbd.ttf", "Comic Sans MS Bold.ttf"]),
            face!(700, true, ["comicz.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Impact"],
        faces: &[face!(400, false, ["impact.ttf", "Impact.ttf"])],
    },
    KnownFamily {
        names: &["Lucida Console"],
        faces: &[face!(400, false, ["lucon.ttf"])],
    },
    KnownFamily {
        names: &["Menlo"],
        faces: &[face!(400, false, ["Menlo.ttc"])],
    },
    KnownFamily {
        names: &["DejaVu Sans"],
        faces: &[
            face!(400, false, ["DejaVuSans.ttf"]),
            face!(400, true, ["DejaVuSans-Oblique.ttf"]),
            face!(700, false, ["DejaVuSans-Bold.ttf"]),
            face!(700, true, ["DejaVuSans-BoldOblique.ttf"]),
        ],
    },
    KnownFamily {
        names: &["DejaVu Serif"],
        faces: &[
            face!(400, false, ["DejaVuSerif.ttf"]),
            face!(700, false, ["DejaVuSerif-Bold.ttf"]),
        ],
    },
    KnownFamily {
        names: &["DejaVu Sans Mono"],
        faces: &[
            face!(400, false, ["DejaVuSansMono.ttf"]),
            face!(700, false, ["DejaVuSansMono-Bold.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Noto Sans"],
        faces: &[
            face!(400, false, ["NotoSans-Regular.ttf"]),
            face!(400, true, ["NotoSans-Italic.ttf"]),
            face!(700, false, ["NotoSans-Bold.ttf"]),
            face!(700, true, ["NotoSans-BoldItalic.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Noto Serif"],
        faces: &[
            face!(400, false, ["NotoSerif-Regular.ttf"]),
            face!(700, false, ["NotoSerif-Bold.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Noto Sans Mono"],
        faces: &[face!(400, false, ["NotoSansMono-Regular.ttf"])],
    },
    KnownFamily {
        names: &["FreeSans"],
        faces: &[
            face!(400, false, ["FreeSans.ttf"]),
            face!(700, false, ["FreeSansBold.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Segoe UI Symbol"],
        faces: &[face!(400, false, ["seguisym.ttf"])],
    },
    KnownFamily {
        names: &["Segoe UI Emoji"],
        faces: &[face!(400, false, ["seguiemj.ttf"])],
    },
    KnownFamily {
        names: &["Apple Color Emoji"],
        faces: &[face!(400, false, ["Apple Color Emoji.ttc"])],
    },
    KnownFamily {
        names: &["Noto Color Emoji"],
        faces: &[face!(400, false, ["NotoColorEmoji.ttf"])],
    },
    KnownFamily {
        names: &["Apple Symbols"],
        faces: &[face!(400, false, ["Apple Symbols.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans Symbols2"],
        faces: &[face!(400, false, ["NotoSansSymbols2-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Nirmala UI"],
        faces: &[
            face!(400, false, ["Nirmala.ttc", "NirmalaUI.ttf", "nirmala.ttf"]),
            face!(700, false, ["NirmalaB.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Mangal"],
        faces: &[
            face!(400, false, ["mangal.ttf"]),
            face!(700, false, ["mangalb.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Yu Gothic"],
        faces: &[
            face!(300, false, ["YuGothL.ttc"]),
            face!(400, false, ["YuGothR.ttc"]),
            face!(500, false, ["YuGothM.ttc"]),
            face!(700, false, ["YuGothB.ttc"]),
        ],
    },
    KnownFamily {
        names: &["Meiryo"],
        faces: &[
            face!(400, false, ["meiryo.ttc"]),
            face!(700, false, ["meiryob.ttc"]),
        ],
    },
    KnownFamily {
        names: &["MS Gothic"],
        faces: &[face!(400, false, ["msgothic.ttc"])],
    },
    KnownFamily {
        names: &["Microsoft YaHei"],
        faces: &[
            face!(300, false, ["msyhl.ttc"]),
            face!(400, false, ["msyh.ttc"]),
            face!(700, false, ["msyhbd.ttc"]),
        ],
    },
    KnownFamily {
        names: &["SimSun"],
        faces: &[face!(400, false, ["simsun.ttc"])],
    },
    KnownFamily {
        names: &["Microsoft JhengHei"],
        faces: &[
            face!(300, false, ["msjhl.ttc"]),
            face!(400, false, ["msjh.ttc"]),
            face!(700, false, ["msjhbd.ttc"]),
        ],
    },
    KnownFamily {
        names: &["MingLiU"],
        faces: &[face!(400, false, ["mingliu.ttc"])],
    },
    KnownFamily {
        names: &["Malgun Gothic"],
        faces: &[
            face!(300, false, ["malgunsl.ttf"]),
            face!(400, false, ["malgun.ttf"]),
            face!(700, false, ["malgunbd.ttf"]),
        ],
    },
    KnownFamily {
        names: &["Gulim"],
        faces: &[face!(400, false, ["gulim.ttc"])],
    },
    KnownFamily {
        names: &["Noto Sans Arabic"],
        faces: &[face!(400, false, ["NotoSansArabic-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans Hebrew"],
        faces: &[face!(400, false, ["NotoSansHebrew-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans Devanagari"],
        faces: &[face!(400, false, ["NotoSansDevanagari-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans JP", "Noto Sans CJK JP"],
        faces: &[face!(
            400,
            false,
            ["NotoSansJP-Regular.ttf", "NotoSansCJK-Regular.ttc"]
        )],
    },
    KnownFamily {
        names: &["Noto Sans SC", "Noto Sans CJK SC"],
        faces: &[face!(400, false, ["NotoSansSC-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans TC", "Noto Sans CJK TC"],
        faces: &[face!(400, false, ["NotoSansTC-Regular.ttf"])],
    },
    KnownFamily {
        names: &["Noto Sans KR", "Noto Sans CJK KR"],
        faces: &[face!(400, false, ["NotoSansKR-Regular.ttf"])],
    },
];

/// Famílias candidatas para cada genérica, na ordem de preferência
/// (a primeira instalada vale). Como no Chrome do Windows: `sans-serif` é
/// Arial, `system-ui` e `ui-sans-serif` são Segoe UI, `serif` é Times New
/// Roman, `monospace` é Consolas.
pub(crate) fn generic_candidates(id: u32) -> &'static [&'static str] {
    match id {
        family::SANS_SERIF => &["Arial", "DejaVu Sans", "Noto Sans", "FreeSans", "Segoe UI"],
        family::SERIF => &["Times New Roman", "Georgia", "DejaVu Serif", "Noto Serif"],
        family::MONOSPACE => &[
            "Consolas",
            "Menlo",
            "Courier New",
            "DejaVu Sans Mono",
            "Noto Sans Mono",
        ],
        family::CURSIVE => &["Comic Sans MS", "Segoe UI", "Arial", "DejaVu Sans"],
        family::FANTASY => &["Impact", "Segoe UI", "Arial", "DejaVu Sans"],
        family::EMOJI => &[
            "Segoe UI Emoji",
            "Apple Color Emoji",
            "Noto Color Emoji",
            "Segoe UI Symbol",
            "Noto Sans Symbols2",
        ],
        family::MATH => &["Cambria", "Times New Roman", "DejaVu Serif"],
        // system-ui, ui-sans-serif e a fonte padrão.
        _ => DEFAULT_SANS,
    }
}

pub(crate) const DEFAULT_SANS: &[&str] =
    &["Segoe UI", "Arial", "DejaVu Sans", "Noto Sans", "FreeSans"];

/// Últimos recursos para caracteres que nenhuma família da lista tem.
pub(crate) const FALLBACKS: &[&str] = &[
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Apple Color Emoji",
    "Noto Color Emoji",
    "Apple Symbols",
    "Tahoma",
    "Nirmala UI",
    "Mangal",
    "Microsoft YaHei",
    "Yu Gothic",
    "Microsoft JhengHei",
    "Malgun Gothic",
    "SimSun",
    "Meiryo",
    "MS Gothic",
    "MingLiU",
    "Gulim",
    "Noto Sans Arabic",
    "Noto Sans Hebrew",
    "Noto Sans Devanagari",
    "Noto Sans SC",
    "Noto Sans JP",
    "Noto Sans TC",
    "Noto Sans KR",
    "DejaVu Sans",
    "Noto Sans Symbols2",
];

/// Famílias preferidas por escrita (árabe, hebraico, índico, CJK: japonês,
/// chinês simplificado/tradicional, coreano).
pub(crate) fn script_fallbacks(script: rush_unicode::Script) -> &'static [&'static str] {
    match &script.code() {
        b"Hira" | b"Kana" | b"Hrkt" => &["Yu Gothic", "Meiryo", "MS Gothic", "Noto Sans JP"],
        b"Hang" => &["Malgun Gothic", "Gulim", "Noto Sans KR"],
        b"Bopo" => &["Microsoft JhengHei", "MingLiU", "Noto Sans TC"],
        b"Hani" => &[
            "Microsoft YaHei",
            "Yu Gothic",
            "Microsoft JhengHei",
            "Malgun Gothic",
            "SimSun",
            "Noto Sans SC",
            "Noto Sans JP",
        ],
        b"Deva" | b"Beng" | b"Guru" | b"Gujr" | b"Orya" | b"Taml" | b"Telu" | b"Knda" | b"Mlym" => {
            &["Nirmala UI", "Mangal", "Noto Sans Devanagari"]
        }
        b"Arab" | b"Syrc" => &[
            "Tahoma",
            "Segoe UI",
            "Arial",
            "Times New Roman",
            "Noto Sans Arabic",
        ],
        b"Hebr" => &[
            "Segoe UI",
            "Arial",
            "Tahoma",
            "Times New Roman",
            "Noto Sans Hebrew",
        ],
        _ => &[],
    }
}

pub(crate) fn font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        dirs.push(windir.join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for d in [
            "/usr/share/fonts/truetype/dejavu",
            "/usr/share/fonts/TTF",
            "/usr/share/fonts/dejavu",
            "/usr/share/fonts/truetype/noto",
            "/usr/share/fonts/noto",
            "/usr/share/fonts/truetype/liberation",
            "/usr/share/fonts/liberation",
            "/usr/share/fonts/truetype/freefont",
            "/usr/share/fonts/truetype/croscore",
        ] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs
}

/// Índice da família conhecida pelo id (`family::id` de um dos nomes).
pub(crate) fn known_by_id(id: u32) -> Option<usize> {
    FAMILIES
        .iter()
        .position(|f| f.names.iter().any(|n| family::id(n) == id))
}

/// Interpreta um nome de `local()` ("Arial Bold", "Arial-BoldMT",
/// "Roboto-Regular"): família conhecida, peso e itálico.
pub(crate) fn parse_local(name: &str) -> Option<(&'static KnownFamily, u16, bool)> {
    let squash = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let n = squash(name);
    let mut best: Option<(&KnownFamily, usize)> = None;
    for f in FAMILIES {
        for alias in f.names {
            let a = squash(alias);
            if n.starts_with(&a) && best.map_or(true, |b| a.len() > b.1) {
                best = Some((f, a.len()));
            }
        }
    }
    let (fam, len) = best?;
    let style = &n[len..];
    let italic = style.contains("italic") || style.contains("oblique");
    let weight = if style.contains("semibold") || style.contains("demibold") {
        600
    } else if style.contains("extrabold") || style.contains("black") || style.contains("heavy") {
        900
    } else if style.contains("bold") {
        700
    } else if style.contains("semilight") {
        350
    } else if style.contains("light") {
        300
    } else if style.contains("medium") {
        500
    } else {
        400
    };
    Some((fam, weight, italic))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_names() {
        let (f, w, i) = parse_local("Arial-BoldMT").unwrap();
        assert_eq!((f.names[0], w, i), ("Arial", 700, false));
        let (f, w, _) = parse_local("ArialMT").unwrap();
        assert_eq!((f.names[0], w), ("Arial", 400));
        let (f, w, i) = parse_local("Liberation Sans Bold").unwrap();
        assert_eq!((f.names[0], w, i), ("Arial", 700, false));
        let (f, w, _) = parse_local("Segoe UI Semibold").unwrap();
        assert_eq!((f.names[0], w), ("Segoe UI", 600));
        assert!(parse_local("Roboto").is_none());
    }

    #[test]
    fn generic_lists() {
        assert_eq!(generic_candidates(family::SANS_SERIF)[0], "Arial");
        assert_eq!(generic_candidates(family::SYSTEM_UI)[0], "Segoe UI");
        assert_eq!(generic_candidates(family::UI_SANS_SERIF)[0], "Segoe UI");
        assert_eq!(generic_candidates(family::MONOSPACE)[0], "Consolas");
        assert_eq!(generic_candidates(family::SERIF)[0], "Times New Roman");
        assert!(known_by_id(family::id("helvetica")).is_some());
    }
}
