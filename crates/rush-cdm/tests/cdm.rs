//! CDM Clear Key, decifragem pela CNG, escolha de configuração e o host.
//!
//! Vetores conhecidos do NIST SP 800-38A (F.1.1, F.2.1 e F.5.1) para o
//! adaptador; o resto cifra com a própria CNG e confere a volta, e o
//! padrão/encadeamento do `cbcs` é conferido bloco a bloco contra o AES-ECB.

use rush_cdm::aes::Key;
use rush_cdm::clearkey::{ClearKeyCdm, ClearKeySystem};
use rush_cdm::decrypt::{decrypt_sample, encrypt_sample};
use rush_cdm::host::CdmHost;
use rush_cdm::pack::{encrypt_fmp4, PackOptions};
use rush_cdm::text::{b64url_decode, b64url_encode, parse_json};
use rush_cdm::{
    Answer, Cdm, CdmEvent, Configuration, DecryptError, ErrorKind, InitDataType, KeyStatus,
    KeySystem, MessageType, Registry, SessionType,
};
use rush_ipc::eme::{CdmReply, CdmRequest, CdmValue};
use rush_media::cenc::{Pattern, SampleEncryption, Scheme, Subsample, COMMON_SYSTEM_ID};
use rush_media::{demux_file, Event, FragmentedParser, Sample};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn k16(s: &str) -> [u8; 16] {
    hex(s).try_into().unwrap()
}

const NIST_KEY: &str = "2b7e151628aed2a6abf7158809cf4f3c";
const NIST_PT: &str = "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51";

#[test]
fn nist_ecb_cbc_ctr_vectors() {
    let key = Key::new(&k16(NIST_KEY)).expect("CNG");
    // F.1.1 ECB-AES128.Encrypt
    let mut b = hex(NIST_PT);
    assert!(key.ecb_encrypt(&mut b));
    assert_eq!(
        b,
        hex("3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf")
    );
    // F.2.1 CBC-AES128.Encrypt, e a volta (F.2.2), em duas chamadas para
    // conferir o encadeamento pelo IV.
    let mut iv = k16("000102030405060708090a0b0c0d0e0f");
    let mut b = hex(NIST_PT);
    assert!(key.cbc_encrypt(&mut iv, &mut b[..16]));
    assert!(key.cbc_encrypt(&mut iv, &mut b[16..]));
    assert_eq!(
        b,
        hex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2")
    );
    let mut iv = k16("000102030405060708090a0b0c0d0e0f");
    assert!(key.cbc_decrypt(&mut iv, &mut b));
    assert_eq!(b, hex(NIST_PT));
    // F.5.1 CTR-AES128.Encrypt, em pedaços que cortam blocos.
    let mut ctr = k16("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff");
    let mut b = hex(NIST_PT);
    let want = hex("874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff");
    assert!(key.ctr_xor(&mut ctr, &mut b));
    assert_eq!(b, want);
    assert_eq!(ctr, k16("f0f1f2f3f4f5f6f7f8f9fafbfcfdff01"));
}

fn sample(scheme: Scheme, iv: &[u8], subs: &[(u32, u32)], pattern: (u8, u8)) -> SampleEncryption {
    SampleEncryption {
        scheme,
        kid: [3; 16],
        iv: iv.to_vec(),
        subsamples: subs
            .iter()
            .map(|&(clear, protected)| Subsample { clear, protected })
            .collect(),
        pattern: Pattern {
            crypt: pattern.0,
            skip: pattern.1,
        },
    }
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + 3) as u8).collect()
}

#[test]
fn cenc_subsamples_continue_counter_across_partial_blocks() {
    let key = Key::new(&[9; 16]).unwrap();
    // Faixas protegidas de 20 e 30 bytes: o contador segue no meio do bloco.
    let e = sample(
        Scheme::Cenc,
        &[1, 2, 3, 4, 5, 6, 7, 8],
        &[(5, 20), (7, 30), (4, 0)],
        (0, 0),
    );
    let plain = bytes(66);
    let mut enc = plain.clone();
    encrypt_sample(&key, &e, &mut enc).unwrap();
    // Conferência independente: fluxo CTR sobre os 50 bytes juntos.
    let mut joined: Vec<u8> = [&plain[5..25], &plain[32..62]].concat();
    let mut ctr = [0u8; 16];
    ctr[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(key.ctr_xor(&mut ctr, &mut joined));
    assert_eq!(&enc[..5], &plain[..5]);
    assert_eq!(&enc[5..25], &joined[..20]);
    assert_eq!(&enc[25..32], &plain[25..32]);
    assert_eq!(&enc[32..62], &joined[20..]);
    assert_eq!(&enc[62..], &plain[62..]);
    decrypt_sample(&key, &e, &mut enc).unwrap();
    assert_eq!(enc, plain);
}

#[test]
fn cbcs_pattern_resets_iv_per_subsample_and_leaves_partial_block() {
    let key = Key::new(&[5; 16]).unwrap();
    let iv = [0x42u8; 16];
    // Subamostra 1: 2 de claro + 16*21+5 protegidos (blocos 0, 10 e 20
    // cifrados, 5 bytes finais em claro); subamostra 2: 3 + 32 (bloco 0).
    let p1 = 16 * 21 + 5;
    let e = sample(Scheme::Cbcs, &iv, &[(2, p1 as u32), (3, 32)], (1, 9));
    let plain = bytes(2 + p1 + 3 + 32);
    let mut enc = plain.clone();
    encrypt_sample(&key, &e, &mut enc).unwrap();
    // Conferência bloco a bloco com o AES-ECB: C = E(P ^ anterior).
    let ecb = |prev: &[u8], p: &[u8]| -> Vec<u8> {
        let mut b: Vec<u8> = p.iter().zip(prev).map(|(a, b)| a ^ b).collect();
        assert!(key.ecb_encrypt(&mut b));
        b
    };
    let s = 2;
    let c0 = ecb(&iv, &plain[s..s + 16]);
    let c10 = ecb(&c0, &plain[s + 160..s + 176]);
    let c20 = ecb(&c10, &plain[s + 320..s + 336]);
    assert_eq!(&enc[s..s + 16], &c0[..]);
    assert_eq!(&enc[s + 16..s + 160], &plain[s + 16..s + 160]);
    assert_eq!(&enc[s + 160..s + 176], &c10[..]);
    assert_eq!(&enc[s + 320..s + 336], &c20[..]);
    assert_eq!(
        &enc[s + 336..s + p1],
        &plain[s + 336..s + p1],
        "bloco parcial em claro"
    );
    // O IV volta ao início na segunda subamostra.
    let s2 = 2 + p1 + 3;
    assert_eq!(&enc[s2..s2 + 16], &ecb(&iv, &plain[s2..s2 + 16])[..]);
    assert_eq!(&enc[s2 + 16..], &plain[s2 + 16..]);
    decrypt_sample(&key, &e, &mut enc).unwrap();
    assert_eq!(enc, plain);
}

#[test]
fn cbcs_without_pattern_and_whole_sample() {
    let key = Key::new(&[6; 16]).unwrap();
    let e = sample(Scheme::Cbcs, &[7; 16], &[], (0, 0));
    let plain = bytes(16 * 4 + 9);
    let mut enc = plain.clone();
    encrypt_sample(&key, &e, &mut enc).unwrap();
    assert_ne!(&enc[..64], &plain[..64]);
    assert_eq!(&enc[64..], &plain[64..]);
    decrypt_sample(&key, &e, &mut enc).unwrap();
    assert_eq!(enc, plain);
}

#[test]
fn malformed_and_unsupported_samples() {
    let key = Key::new(&[1; 16]).unwrap();
    let mut d = bytes(10);
    let e = sample(Scheme::Cenc, &[0; 8], &[(5, 20)], (0, 0));
    assert_eq!(
        decrypt_sample(&key, &e, &mut d),
        Err(DecryptError::Malformed)
    );
    let e = sample(Scheme::Cenc, &[0; 8], &[(2, 3)], (0, 0));
    assert_eq!(
        decrypt_sample(&key, &e, &mut d),
        Err(DecryptError::Malformed)
    );
    let e = sample(Scheme::Cenc, &[0; 4], &[], (0, 0));
    assert_eq!(
        decrypt_sample(&key, &e, &mut d),
        Err(DecryptError::Malformed)
    );
    let e = sample(Scheme::Cens, &[0; 8], &[], (1, 9));
    assert_eq!(
        decrypt_sample(&key, &e, &mut d),
        Err(DecryptError::Unsupported)
    );
}

#[test]
fn base64url_and_json() {
    assert_eq!(b64url_encode(&[0xfb, 0xff]), "-_8");
    assert_eq!(b64url_decode("-_8").unwrap(), vec![0xfb, 0xff]);
    assert_eq!(b64url_decode("-_8=").unwrap(), vec![0xfb, 0xff]);
    assert!(b64url_decode("a").is_none());
    assert!(b64url_decode("+/").is_none());
    let j = parse_json(r#" {"a":[1,true,null,"x\u00e9\ud83d\ude00"],"b":{"c":-1.5e2}} "#).unwrap();
    assert_eq!(
        j.get("a").unwrap().as_arr().unwrap()[3].as_str(),
        Some("xé😀")
    );
    assert!(parse_json("{\"a\":1,}").is_none());
    assert!(parse_json("[1] x").is_none());
}

const KID: [u8; 16] = *b"0123456789abcdef";
const KEY: [u8; 16] = *b"chave-de-teste!!";

fn license(kid: &[u8], key: &[u8]) -> Vec<u8> {
    format!(
        r#"{{"keys":[{{"kty":"oct","k":"{}","kid":"{}"}}],"type":"temporary"}}"#,
        b64url_encode(key),
        b64url_encode(kid)
    )
    .into_bytes()
}

fn common_pssh(kids: &[[u8; 16]]) -> Vec<u8> {
    let mut b = vec![1, 0, 0, 0];
    b.extend_from_slice(&COMMON_SYSTEM_ID);
    b.extend_from_slice(&(kids.len() as u32).to_be_bytes());
    for k in kids {
        b.extend_from_slice(k);
    }
    b.extend_from_slice(&0u32.to_be_bytes());
    let mut v = ((b.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(b"pssh");
    v.extend(b);
    v
}

#[test]
fn clear_key_session_flow() {
    let mut cdm = ClearKeyCdm::default();
    assert_eq!(cdm.set_server_certificate(b"x", 0), Ok(Answer::Now(false)));
    assert!(cdm
        .create_session(1, SessionType::PersistentLicense)
        .is_err());
    cdm.create_session(1, SessionType::Temporary).unwrap();
    // update antes de generateRequest: InvalidStateError.
    assert_eq!(
        cdm.update(1, &license(&KID, &KEY), 0).unwrap_err().kind,
        ErrorKind::InvalidState
    );
    let id = cdm
        .generate_request(1, InitDataType::Cenc, &common_pssh(&[KID]), 0)
        .unwrap()
        .now()
        .unwrap();
    assert!(!id.is_empty());
    let ev = cdm.take_events();
    let [CdmEvent::Message {
        session: 1,
        message_type: MessageType::LicenseRequest,
        data,
    }] = &ev[..]
    else {
        panic!("{ev:?}")
    };
    let msg = parse_json(std::str::from_utf8(data).unwrap()).unwrap();
    assert_eq!(
        msg.get("kids").unwrap().as_arr().unwrap()[0].as_str(),
        Some(b64url_encode(&KID).as_str())
    );
    assert_eq!(msg.get("type").unwrap().as_str(), Some("temporary"));
    assert!(cdm
        .generate_request(1, InitDataType::Cenc, &common_pssh(&[KID]), 0)
        .is_err());
    assert!(!cdm.has_key(&KID));

    // Licenças inválidas: TypeError.
    for bad in [
        &b"nada"[..],
        br#"{"keys":[]}"#,
        br#"{"keys":[{"kty":"RSA","k":"AAAA","kid":"AAAA"}]}"#,
        br#"{"keys":[{"kty":"oct","k":"AAAA","kid":"AAAA"}]}"#,
    ] {
        assert_eq!(
            cdm.update(1, bad, 0).unwrap_err().kind,
            ErrorKind::Type,
            "{bad:?}"
        );
    }
    cdm.update(1, &license(&KID, &KEY), 0).unwrap();
    assert_eq!(cdm.key_statuses(1), vec![(KID.to_vec(), KeyStatus::Usable)]);
    assert_eq!(
        cdm.take_events(),
        vec![CdmEvent::KeyStatusesChanged { session: 1 }]
    );
    assert!(cdm.has_key(&KID));

    // Decifra com a chave da licença.
    let key = Key::new(&KEY).unwrap();
    let mut e = sample(Scheme::Cenc, &[1; 8], &[(4, 40)], (0, 0));
    e.kid = KID;
    let plain = bytes(44);
    let mut enc = plain.clone();
    encrypt_sample(&key, &e, &mut enc).unwrap();
    cdm.decrypt(&e, &mut enc).unwrap();
    assert_eq!(enc, plain);
    e.kid = [0; 16];
    assert_eq!(cdm.decrypt(&e, &mut enc), Err(DecryptError::NoKey));

    // remove: chaves liberadas.
    cdm.remove(1, 0).unwrap();
    assert_eq!(
        cdm.key_statuses(1),
        vec![(KID.to_vec(), KeyStatus::Released)]
    );
    assert!(!cdm.has_key(&KID));
    cdm.take_events();
    // close: estados vazios e a sessão fecha.
    cdm.close(1, 0).unwrap();
    assert!(cdm.key_statuses(1).is_empty());
    assert!(matches!(
        cdm.take_events().last(),
        Some(CdmEvent::Closed { session: 1, .. })
    ));
    assert!(cdm.update(1, &license(&KID, &KEY), 0).is_err());
}

#[test]
fn clear_key_init_data_types() {
    let mut cdm = ClearKeyCdm::default();
    let keyids = format!(
        r#"{{"kids":["{}","{}"]}}"#,
        b64url_encode(&KID),
        b64url_encode(&[7; 16])
    );
    for (s, t, d, n) in [
        (1, InitDataType::Keyids, keyids.as_bytes().to_vec(), 2),
        (2, InitDataType::Webm, KID.to_vec(), 1),
        (3, InitDataType::Cenc, common_pssh(&[KID, KID]), 1),
    ] {
        cdm.create_session(s, SessionType::Temporary).unwrap();
        cdm.generate_request(s, t, &d, 0).unwrap();
        let ev = cdm.take_events();
        let CdmEvent::Message { data, .. } = &ev[0] else {
            panic!()
        };
        let j = parse_json(std::str::from_utf8(data).unwrap()).unwrap();
        assert_eq!(j.get("kids").unwrap().as_arr().unwrap().len(), n);
    }
    cdm.create_session(4, SessionType::Temporary).unwrap();
    // pssh de outro sistema: NotSupportedError; lixo: TypeError.
    let mut other = common_pssh(&[KID]);
    other[12] ^= 0xff;
    assert_eq!(
        cdm.generate_request(4, InitDataType::Cenc, &other, 0)
            .unwrap_err()
            .kind,
        ErrorKind::NotSupported
    );
    assert_eq!(
        cdm.generate_request(4, InitDataType::Keyids, b"{}", 0)
            .unwrap_err()
            .kind,
        ErrorKind::Type
    );
    assert_eq!(cdm.get_status_for_policy(None), Ok(KeyStatus::Usable));
    assert_eq!(
        cdm.get_status_for_policy(Some("1.4")),
        Ok(KeyStatus::OutputRestricted)
    );
    assert!(cdm.get_status_for_policy(Some("9")).is_err());
}

fn reg() -> Registry {
    let r = Registry::with_platform();
    assert_eq!(r.names(), vec!["org.w3.clearkey"]);
    r
}

fn cfg(json: &str) -> Vec<Configuration> {
    Configuration::parse_list(json).unwrap()
}

#[test]
fn configuration_matching() {
    let r = reg();
    let ok = r
        .request_access(
            "org.w3.clearkey",
            &cfg(r#"[{"label":"a","initDataTypes":["cenc","foo"],"videoCapabilities":[{"contentType":"video/webm; codecs=\"vp9\""},{"contentType":"video/mp4; codecs=\"avc1.42E01E\"","encryptionScheme":"cbcs"}],"audioCapabilities":[{"contentType":"audio/mp4; codecs=\"mp4a.40.2\""}]}]"#),
        )
        .unwrap();
    assert_eq!(ok.label, "a");
    assert_eq!(ok.init_data_types, vec!["cenc"]);
    assert_eq!(ok.video.len(), 1);
    assert_eq!(ok.video[0].encryption_scheme.as_deref(), Some("cbcs"));
    assert_eq!(ok.session_types, Some(vec!["temporary".to_string()]));
    assert_eq!(ok.distinctive_identifier.as_str(), "not-allowed");
    assert_eq!(ok.persistent_state.as_str(), "not-allowed");
    // Volta pelo JSON.
    assert_eq!(Configuration::parse(&ok.to_json()).unwrap(), ok);

    let rejected = [
        // Key system que o Rush não tem: nunca finge.
        (
            "com.widevine.alpha",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        (
            "com.microsoft.playready",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        // Sem codecs, codec errado para o tipo, robustez, esquema desconhecido.
        (
            "org.w3.clearkey",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4"}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4; codecs=\"mp4a.40.2\""}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\"","robustness":"HW_SECURE_ALL"}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\"","encryptionScheme":"cens"}]}]"#,
        ),
        // Sessão persistente, estado e identificador exigidos.
        (
            "org.w3.clearkey",
            r#"[{"sessionTypes":["persistent-license"],"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"persistentState":"required","videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"distinctiveIdentifier":"required","videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        // Nenhuma capacidade, ou initDataTypes sem nenhum conhecido.
        ("org.w3.clearkey", r#"[{"initDataTypes":["cenc"]}]"#),
        (
            "org.w3.clearkey",
            r#"[{"initDataTypes":["fps"],"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
        (
            "org.w3.clearkey",
            r#"[{"videoCapabilities":[{"contentType":""},{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#,
        ),
    ];
    for (ks, c) in rejected {
        let e = r.request_access(ks, &cfg(c)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotSupported, "{ks} {c}");
    }
    // A segunda configuração serve quando a primeira não.
    let ok = r
        .request_access(
            "org.w3.clearkey",
            &cfg(r#"[{"label":"x","videoCapabilities":[{"contentType":"video/mp4; codecs=\"hvc1.1.6.L93.B0\""}]},{"label":"y","audioCapabilities":[{"contentType":"audio/mp4; codecs=\"mp4a.40.2\""}]}]"#),
        )
        .unwrap();
    assert_eq!(ok.label, "y");
    assert!(ClearKeySystem.is_type_supported(
        "video/mp4; codecs=\"avc1.64001f\"",
        true,
        "",
        Some("cbcs-1-9")
    ));
}

#[test]
fn host_round_trip() {
    let mut h = CdmHost::new(reg());
    let r = h.handle(CdmRequest::Access {
        req: 1,
        key_system: "org.w3.clearkey".into(),
        configs: r#"[{"initDataTypes":["keyids"],"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\""}]}]"#.into(),
    });
    let [CdmReply::Done {
        req: 1,
        value: CdmValue::Text(config),
    }] = &r[..]
    else {
        panic!("{r:?}")
    };
    let r = h.handle(CdmRequest::CreateKeys {
        req: 2,
        keys: 10,
        key_system: "org.w3.clearkey".into(),
        config: config.clone(),
    });
    assert!(matches!(r[..], [CdmReply::Done { req: 2, .. }]));
    h.handle(CdmRequest::CreateSession {
        keys: 10,
        session: 20,
        session_type: SessionType::Temporary,
    });
    let init = format!(r#"{{"kids":["{}"]}}"#, b64url_encode(&KID));
    let r = h.handle(CdmRequest::GenerateRequest {
        req: 3,
        session: 20,
        init_data_type: "keyids".into(),
        init_data: init.into_bytes(),
    });
    assert!(matches!(
        &r[0],
        CdmReply::Done {
            req: 3,
            value: CdmValue::Text(_)
        }
    ));
    assert!(matches!(
        &r[1],
        CdmReply::Message {
            session: 20,
            message_type: MessageType::LicenseRequest,
            ..
        }
    ));
    let r = h.handle(CdmRequest::Update {
        req: 4,
        session: 20,
        response: license(&KID, &KEY),
    });
    let CdmReply::KeyStatuses {
        session: 20,
        statuses,
        expiration,
    } = &r[1]
    else {
        panic!("{r:?}")
    };
    assert_eq!(statuses, &vec![(KID.to_vec(), KeyStatus::Usable)]);
    assert!(expiration.is_nan());
    let cdm = h.instance(10).unwrap();
    assert!(rush_cdm::host::lock(&cdm).has_key(&KID));
    // Sessão de outra página / desconhecida: erro, não pânico.
    let r = h.handle(CdmRequest::Update {
        req: 5,
        session: 99,
        response: vec![],
    });
    assert!(matches!(&r[0], CdmReply::Failed { req: 5, .. }));
    let r = h.handle(CdmRequest::Close {
        req: 6,
        session: 20,
    });
    assert!(matches!(
        r.last(),
        Some(CdmReply::Closed { session: 20, .. })
    ));
    h.handle(CdmRequest::DestroyKeys { keys: 10 });
    assert!(h.instance(10).is_none());
}

fn frag() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rush-media/tests/data/frag.mp4"
    ))
    .unwrap()
}

fn demux(bytes: &[u8]) -> (Vec<rush_media::cenc::InitData>, Vec<Sample>) {
    let mut p = FragmentedParser::new();
    let (mut inits, mut samples) = (Vec::new(), Vec::new());
    // Em pedaços de 1000 bytes, como um appendBuffer picado.
    for c in bytes.chunks(1000) {
        for e in p.push(c).unwrap() {
            match e {
                Event::Protection(d) => inits.push(d),
                Event::Samples(s) => samples.extend(s),
                Event::Init(_) => {}
            }
        }
    }
    (inits, samples)
}

#[test]
fn packaged_fmp4_decrypts_back_to_the_original() {
    let src = frag();
    let (_, plain) = demux_file(&src).unwrap();
    for (scheme, pssh) in [(Scheme::Cenc, true), (Scheme::Cbcs, false)] {
        let enc = encrypt_fmp4(
            &src,
            &PackOptions {
                scheme,
                kid: KID,
                key: KEY,
                pssh,
            },
        )
        .unwrap();
        let (inits, samples) = demux(&enc);
        assert_eq!(inits.len(), 1);
        let init_type = match &inits[0] {
            rush_media::cenc::InitData::Pssh(_) => InitDataType::Cenc,
            rush_media::cenc::InitData::KeyIds(_) => InitDataType::Keyids,
        };
        let init_data = match &inits[0] {
            rush_media::cenc::InitData::Pssh(p) => p.clone(),
            rush_media::cenc::InitData::KeyIds(k) => rush_cdm::initdata::keyids_json(
                &k.iter().map(|k| k.to_vec()).collect::<Vec<_>>(),
                None,
            ),
        };
        assert_eq!(samples.len(), plain.len());
        // Fluxo do Clear Key a partir dos dados de inicialização do arquivo.
        let mut cdm = ClearKeyCdm::default();
        cdm.create_session(1, SessionType::Temporary).unwrap();
        cdm.generate_request(1, init_type, &init_data, 0).unwrap();
        cdm.update(1, &license(&KID, &KEY), 0).unwrap();
        let mut differ = 0;
        let mut by_track: Vec<&Sample> = plain.iter().collect();
        by_track.sort_by(|a, b| {
            (a.track_id, a.dts)
                .partial_cmp(&(b.track_id, b.dts))
                .unwrap()
        });
        let mut got: Vec<Sample> = samples.clone();
        got.sort_by(|a, b| {
            (a.track_id, a.dts)
                .partial_cmp(&(b.track_id, b.dts))
                .unwrap()
        });
        for (s, p) in got.iter_mut().zip(by_track) {
            let e = s.encryption.clone().expect("amostra cifrada");
            assert_eq!(e.scheme, scheme);
            differ += usize::from(s.data != p.data);
            cdm.decrypt(&e, &mut s.data).unwrap();
            assert_eq!(
                s.data, p.data,
                "{scheme:?} faixa {} dts {}",
                s.track_id, s.dts
            );
            assert_eq!((s.pts, s.keyframe), (p.pts, p.keyframe));
        }
        assert!(
            differ > plain.len() / 2,
            "{scheme:?}: só {differ} amostras mudaram"
        );
    }
}

/// Um CDM de caminho protegido e assíncrono, como o PlayReady do
/// `rush-mfplayer` (que responde por eventos com ids de promessa): confere
/// que o host aceita [`Answer::Later`] + [`CdmEvent::Settled`] e o aviso.
mod protected {
    use super::*;
    use rush_cdm::{MediaPath, Notify, Reply, Requirement, SampleEncryption};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Sys;
    struct Fake {
        notify: Option<Notify>,
        events: Vec<CdmEvent>,
    }

    impl KeySystem for Sys {
        fn name(&self) -> &str {
            "com.exemplo.protegido"
        }
        fn path(&self) -> MediaPath {
            MediaPath::Protected
        }
        fn init_data_types(&self) -> &[InitDataType] {
            &[InitDataType::Cenc]
        }
        fn session_types(&self) -> &[SessionType] {
            &[SessionType::Temporary, SessionType::PersistentLicense]
        }
        fn distinctive_identifier(&self) -> Requirement {
            Requirement::Optional
        }
        fn persistent_state(&self) -> Requirement {
            Requirement::Optional
        }
        fn is_type_supported(&self, _: &str, _: bool, r: &str, _: Option<&str>) -> bool {
            r.is_empty() || r == "3000"
        }
        // O sistema decide sozinho (o PlayReady pergunta ao Media Foundation).
        fn supported_configuration(&self, c: &Configuration) -> Option<Configuration> {
            (c.label == "aceita").then(|| c.clone())
        }
        fn create(&self, _: &Configuration) -> Result<Box<dyn Cdm>, rush_cdm::CdmError> {
            Ok(Box::new(Fake {
                notify: None,
                events: Vec::new(),
            }))
        }
    }

    impl Fake {
        fn later<T>(&mut self, req: u32, v: CdmValue) -> Reply<T> {
            self.events.push(CdmEvent::Settled { req, result: Ok(v) });
            Ok(Answer::Later)
        }
    }

    impl Cdm for Fake {
        fn key_system(&self) -> &str {
            "com.exemplo.protegido"
        }
        fn path(&self) -> MediaPath {
            MediaPath::Protected
        }
        fn set_server_certificate(&mut self, _: &[u8], req: u32) -> Reply<bool> {
            self.later(req, CdmValue::Bool(true))
        }
        fn get_status_for_policy(&self, _: Option<&str>) -> Result<KeyStatus, rush_cdm::CdmError> {
            Ok(KeyStatus::Usable)
        }
        fn create_session(&mut self, _: u32, _: SessionType) -> Result<(), rush_cdm::CdmError> {
            Ok(())
        }
        fn generate_request(
            &mut self,
            _: u32,
            _: InitDataType,
            _: &[u8],
            req: u32,
        ) -> Reply<String> {
            // Só responde "depois": o evento fica pendente até o aviso.
            self.later(req, CdmValue::Text("sessao-do-sistema".into()))
        }
        fn load(&mut self, _: u32, _: &str, req: u32) -> Reply<bool> {
            self.later(req, CdmValue::Bool(false))
        }
        fn update(&mut self, _: u32, _: &[u8], req: u32) -> Reply<()> {
            self.events.push(CdmEvent::Settled {
                req,
                result: Err(rush_cdm::CdmError::new(ErrorKind::Type, "licença ruim")),
            });
            Ok(Answer::Later)
        }
        fn close(&mut self, _: u32, req: u32) -> Reply<()> {
            self.later(req, CdmValue::None)
        }
        fn remove(&mut self, _: u32, req: u32) -> Reply<()> {
            self.later(req, CdmValue::None)
        }
        fn key_statuses(&self, _: u32) -> Vec<(Vec<u8>, KeyStatus)> {
            Vec::new()
        }
        fn take_events(&mut self) -> Vec<CdmEvent> {
            std::mem::take(&mut self.events)
        }
        fn set_notify(&mut self, n: Notify) {
            self.notify = Some(n);
        }
        fn has_key(&self, _: &[u8; 16]) -> bool {
            false
        }
        fn decrypt(&self, _: &SampleEncryption, _: &mut [u8]) -> Result<(), DecryptError> {
            Err(DecryptError::ProtectedPath)
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    #[test]
    fn async_protected_cdm_through_host() {
        let mut reg = Registry::with_platform();
        reg.register(Arc::new(Sys));
        let mut h = CdmHost::new(reg);
        let pinged = Arc::new(AtomicUsize::new(0));
        let p = Arc::clone(&pinged);
        h.set_notify(Arc::new(move || {
            p.fetch_add(1, Ordering::SeqCst);
        }));
        let r = h.handle(CdmRequest::Access {
            req: 1,
            key_system: "com.exemplo.protegido".into(),
            configs: r#"[{"label":"recusa"},{"label":"aceita","videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.42E01E\"","robustness":"3000"}]}]"#.into(),
        });
        let [CdmReply::Done {
            value: CdmValue::Text(cfg),
            ..
        }] = &r[..]
        else {
            panic!("{r:?}")
        };
        assert!(cfg.contains("\"label\":\"aceita\""));
        let r = h.handle(CdmRequest::CreateKeys {
            req: 2,
            keys: 7,
            key_system: "com.exemplo.protegido".into(),
            config: cfg.clone(),
        });
        // A página fica sabendo que o caminho é protegido.
        assert_eq!(
            r,
            vec![CdmReply::Done {
                req: 2,
                value: CdmValue::Text("protected".into())
            }]
        );
        let cdm = h.instance(7).unwrap();
        // O aviso chegou ao CDM.
        if let Some(n) = &rush_cdm::host::lock(&cdm)
            .as_any_mut()
            .downcast_mut::<Fake>()
            .unwrap()
            .notify
        {
            n();
        }
        assert_eq!(pinged.load(Ordering::SeqCst), 1);
        h.handle(CdmRequest::CreateSession {
            keys: 7,
            session: 3,
            session_type: SessionType::Temporary,
        });
        let r = h.handle(CdmRequest::GenerateRequest {
            req: 4,
            session: 3,
            init_data_type: "cenc".into(),
            init_data: vec![1],
        });
        // Sem resposta imediata; o Settled pendente vira a resposta.
        assert_eq!(
            r,
            vec![CdmReply::Done {
                req: 4,
                value: CdmValue::Text("sessao-do-sistema".into())
            }]
        );
        let r = h.handle(CdmRequest::Update {
            req: 5,
            session: 3,
            response: vec![1],
        });
        assert!(
            matches!(&r[..], [CdmReply::Failed { req: 5, error }] if error.kind == ErrorKind::Type)
        );
        assert!(h.poll().is_empty());
        assert_eq!(
            rush_cdm::host::lock(&cdm)
                .decrypt(&sample(Scheme::Cenc, &[0; 8], &[], (0, 0)), &mut []),
            Err(DecryptError::ProtectedPath)
        );
    }
}
