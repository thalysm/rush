// Recursos do Windows (ícone, versão e manifesto) sem compilador de
// recursos: escreve o `.res` binário, que o link.exe aceita direto.
// Incluído pelos build.rs de apps/rush e apps/rush-setup.

struct Version<'a> {
    name: &'a str,
    description: &'a str,
    file: &'a str,
}

fn align4(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Um recurso: cabeçalho RESOURCEHEADER e os dados, alinhados em 4.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for v in [0xffff, kind, 0xffff, id] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0x0416u16.to_le_bytes()); // português do Brasil
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(data);
    align4(out);
}

/// Bloco do VERSIONINFO: tamanho, tamanho do valor, tipo, chave e filhos.
fn block(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    let len = if text { value.len() / 2 } else { value.len() };
    b.extend_from_slice(&(len as u16).to_le_bytes());
    b.extend_from_slice(&u16::from(text).to_le_bytes());
    b.extend_from_slice(&utf16z(key));
    align4(&mut b);
    b.extend_from_slice(value);
    for c in children {
        align4(&mut b);
        b.extend_from_slice(c);
    }
    let n = b.len() as u16;
    b[..2].copy_from_slice(&n.to_le_bytes());
    b
}

fn version_info(v: &Version, number: &str) -> Vec<u8> {
    let mut n = number.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    let mut next = || n.next().unwrap_or(0);
    let (hi, lo) = ((next() << 16) | next(), next() << 16);
    let fixed: Vec<u8> = [
        0xfeef_04bd,
        0x0001_0000,
        hi,
        lo,
        hi,
        lo,
        0x3f,
        0,
        0x0004_0004, // Windows NT, 32/64 bits
        1,           // aplicativo
        0,
        0,
        0,
    ]
    .iter()
    .flat_map(|d: &u32| d.to_le_bytes())
    .collect();
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "Projeto Rush"),
        ("FileDescription", v.description),
        ("FileVersion", number),
        ("InternalName", v.name),
        ("LegalCopyright", "MPL-2.0"),
        ("OriginalFilename", v.file),
        ("ProductName", "Rush"),
        ("ProductVersion", number),
    ]
    .iter()
    .map(|(k, t)| block(k, true, &utf16z(t), &[]))
    .collect();
    // 0416 = pt-BR, 04b0 = Unicode.
    let table = block("041604b0", true, &[], &strings);
    let translation: Vec<u8> = [0x0416u16, 0x04b0].iter().flat_map(|w| w.to_le_bytes()).collect();
    block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            block("StringFileInfo", true, &[], &[table]),
            block(
                "VarFileInfo",
                true,
                &[],
                &[block("Translation", false, &translation, &[])],
            ),
        ],
    )
}

/// Monta o `.res` em OUT_DIR e manda o linker usar. `manifest`: XML do
/// manifesto do aplicativo, quando o padrão não serve.
fn embed(ico: &str, v: &Version, manifest: Option<&str>) {
    println!("cargo:rerun-if-changed={ico}");
    println!("cargo:rerun-if-changed=../../tools/winres.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !windows || !msvc {
        return;
    }
    let b = std::fs::read(ico).expect("ícone");
    let count = u16::from_le_bytes([b[4], b[5]]);
    // Todo `.res` de 32 bits começa com um recurso vazio.
    let mut out = Vec::new();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for w in [0xffffu16, 0, 0xffff, 0] {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out.extend_from_slice(&[0; 16]);
    let mut group = b[..6].to_vec();
    for i in 0..count {
        let e = &b[6 + usize::from(i) * 16..][..16];
        let len = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
        let at = u32::from_le_bytes(e[12..].try_into().unwrap()) as usize;
        resource(&mut out, 3, i + 1, 0x1010, &b[at..at + len]);
        group.extend_from_slice(&e[..12]);
        group.extend_from_slice(&(i + 1).to_le_bytes());
    }
    resource(&mut out, 14, 1, 0x1030, &group);
    let number = std::env::var("CARGO_PKG_VERSION").unwrap();
    resource(&mut out, 16, 1, 0x0030, &version_info(v, &number));
    if let Some(m) = manifest {
        resource(&mut out, 24, 1, 0x0030, m.as_bytes());
        // Já vem um manifesto: o linker não precisa inventar outro.
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    }
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("recursos.res");
    std::fs::write(&path, out).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
