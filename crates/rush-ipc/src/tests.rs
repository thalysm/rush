use super::*;
use crate::eme::*;
use crate::frames::*;

fn body(frame: &[u8]) -> &[u8] {
    let n = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    assert_eq!(n, frame.len() - 4, "prefixo de tamanho");
    &frame[4..]
}

fn to_renderer_samples() -> Vec<ToRenderer> {
    let mods = Mods {
        ctrl: true,
        shift: false,
        alt: true,
        meta: false,
    };
    vec![
        ToRenderer::Init {
            js: true,
            reduced_motion: false,
        },
        ToRenderer::Privileged(r#"{"type":"settings","data":{}}"#.into()),
        ToRenderer::Reader("extract".into()),
        ToRenderer::WindowClosed(7),
        ToRenderer::Frames(FrameIn::Context(FrameContext {
            id: 2,
            name: "quadro".into(),
            allowed: Allowed::parse("allow-scripts Allow-Forms outro"),
            opaque_origin: true,
            ancestors: vec!["https://a.com".into(), "null".into()],
            referrer: "https://a.com/".into(),
        })),
        ToRenderer::Frames(FrameIn::Tree(vec![FrameInfo {
            id: 2,
            parent: 1,
            node: 40,
            doc: 3,
            name: String::new(),
            url: Some("https://a.com/x".into()),
        }])),
        ToRenderer::Frames(FrameIn::Opaque {
            node: 4,
            opaque: true,
        }),
        ToRenderer::Frames(FrameIn::Loaded { node: 4, gen: 2 }),
        ToRenderer::Frames(FrameIn::Here {
            node: 4,
            gen: 2,
            url: "https://a.test/vazio".into(),
            html: "<!doctype html>".into(),
        }),
        ToRenderer::Frames(FrameIn::Message(FrameMessage {
            from: 1,
            doc: 1,
            origin: "https://a.com".into(),
            data: "{}".into(),
        })),
        ToRenderer::Frames(FrameIn::Port {
            from: 1,
            doc: 1,
            data: "{}".into(),
        }),
        ToRenderer::Frames(FrameIn::Wheel(Wheel::silent(-40.0))),
        ToRenderer::Frames(FrameIn::Focus(FocusMove::Active(true))),
        ToRenderer::Frames(FrameIn::Focus(FocusMove::Enter { back: true })),
        ToRenderer::Frames(FrameIn::Focus(FocusMove::After {
            node: 9,
            back: false,
        })),
        ToRenderer::Devtools(r#"{"id":1,"method":"DOM.getDocument","params":{}}"#.into()),
        ToRenderer::HistoryGo {
            delta: -3,
            url: "https://a.com/#sec".into(),
            scroll: 40.0,
        },
        ToRenderer::Entry {
            before: 3,
            after: 1,
            scroll: 812.5,
            form: FormState(vec![("text|nome|0".into(), "Zé".into())]),
        },
        ToRenderer::Expect {
            nav: 7,
            url: "https://exemplo.com.br/página".into(),
        },
        ToRenderer::Device(None),
        ToRenderer::Device(Some((2.625, true))),
        ToRenderer::Shot(ShotCmd::Freeze),
        ToRenderer::Shot(ShotCmd::Release),
        ToRenderer::Shot(ShotCmd::Pick {
            seq: 3,
            x: 10.5,
            y: 20.0,
        }),
        ToRenderer::Shot(ShotCmd::Capture {
            id: 7,
            full: false,
            y: 120.0,
            h: 300.5,
        }),
        ToRenderer::Shot(ShotCmd::Cancel(7)),
        ToRenderer::Prefs(RendererPrefs {
            js: false,
            reduced_motion: true,
            dark: true,
            frame_rate: 60,
            font_serif: "Georgia".into(),
            font_sans: "Segoe UI".into(),
            font_mono: "Consolas".into(),
            min_font_size: 12.0,
            spellcheck: true,
            contrast: Some([0, 0xffffff, 0xffff00, 0, 0xffffff, 0x1aebff, 0, 0x3ff23f]),
        }),
        ToRenderer::Commit(Commit {
            nav: 3,
            url: "https://exemplo.com/ã".into(),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: b"<p>oi</p>".to_vec(),
            error: None,
            policy: vec![(false, "img-src 'self'".into()), (true, "x".into())],
            owner: "https://exemplo.com/".into(),
            referrer: 8,
        }),
        ToRenderer::Commit(Commit {
            nav: 4,
            url: "https://x.invalid/".into(),
            status: 0,
            content_type: String::new(),
            body: Vec::new(),
            error: Some("DNS falhou".into()),
            policy: Vec::new(),
            owner: String::new(),
            referrer: 0,
        }),
        ToRenderer::Resize {
            view: Viewport {
                width: 1024.0,
                height: 700.5,
                scale: 1.25,
            },
            surface: Some(Surface {
                width: 1280,
                height: 876,
                handle: 0x1234,
                bytes: 1280 * 876 * 4,
            }),
        },
        ToRenderer::Resize {
            view: Viewport {
                width: 10.0,
                height: 10.0,
                scale: 1.0,
            },
            surface: None,
        },
        ToRenderer::Visibility(false),
        ToRenderer::Input {
            seq: 9,
            event: InputEvent::MouseMove { x: 1.5, y: -2.0 },
        },
        ToRenderer::Input {
            seq: 10,
            event: InputEvent::MouseLeave,
        },
        ToRenderer::Input {
            seq: 11,
            event: InputEvent::Click {
                x: 3.0,
                y: 4.0,
                button: Button::Middle,
                mods,
            },
        },
        ToRenderer::Input {
            seq: 12,
            event: InputEvent::Wheel(Wheel {
                dx: 3.5,
                dy: -100.0,
                smooth: true,
                silent: false,
                mods,
            }),
        },
        ToRenderer::Input {
            seq: 12,
            event: InputEvent::MouseDown {
                x: 3.0,
                y: 4.0,
                button: Button::Forward,
                mods,
            },
        },
        ToRenderer::Input {
            seq: 12,
            event: InputEvent::ScrollToX(40.0),
        },
        ToRenderer::Input {
            seq: 13,
            event: InputEvent::Key {
                key: "ArrowDown".into(),
                mods,
            },
        },
        ToRenderer::Input {
            seq: 14,
            event: InputEvent::MouseDown {
                x: 12.5,
                y: 34.0,
                button: Button::Left,
                mods,
            },
        },
        ToRenderer::Input {
            seq: 15,
            event: InputEvent::MouseUp {
                x: 12.5,
                y: 34.0,
                button: Button::Right,
                mods,
            },
        },
        ToRenderer::Input {
            seq: 16,
            event: InputEvent::KeyDown {
                key: "a".into(),
                code: "KeyA".into(),
                text: "a".into(),
                mods,
                repeat: true,
            },
        },
        ToRenderer::Input {
            seq: 17,
            event: InputEvent::KeyUp {
                key: "a".into(),
                code: "KeyA".into(),
                mods,
            },
        },
        ToRenderer::Input {
            seq: 18,
            event: InputEvent::TextInput("olá".into()),
        },
        ToRenderer::Input {
            seq: 19,
            event: InputEvent::Paste("colado".into()),
        },
        ToRenderer::Input {
            seq: 20,
            event: InputEvent::ScrollTo(123.5),
        },
        ToRenderer::FrameAck,
        ToRenderer::Ping(77),
        ToRenderer::FetchDone {
            id: 5,
            result: Ok(FetchResponse {
                url: "https://a.com/x.css".into(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/css".into())],
                body: b"p{color:red}".to_vec(),
                redirected: true,
                kind: 1,
                from_cache: true,
            }),
        },
        ToRenderer::FetchDone {
            id: 6,
            result: Err("recusado".into()),
        },
        ToRenderer::CookieValue {
            id: 7,
            value: Some("a=1; b=2".into()),
        },
        ToRenderer::CookieValue { id: 8, value: None },
        ToRenderer::CodeValue {
            id: 9,
            code: Some(vec![1, 2, 3]),
        },
        ToRenderer::CodeValue {
            id: 10,
            code: Some(Vec::new()),
        },
        ToRenderer::CodeValue { id: 11, code: None },
        ToRenderer::Capture {
            max_height: 6000,
            js_wait_ms: 1500,
        },
        ToRenderer::Shutdown,
        ToRenderer::StreamHead {
            id: 9,
            resp: FetchResponse {
                url: "https://a.com/stream".into(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/event-stream".into())],
                body: Vec::new(),
                redirected: false,
                kind: 0,
                from_cache: false,
            },
        },
        ToRenderer::StreamChunk {
            id: 9,
            data: b"data: oi\n\n".to_vec(),
        },
        ToRenderer::StreamEnd { id: 9, error: None },
        ToRenderer::WsEvent {
            id: 10,
            event: WsEventMsg::Open {
                protocol: "chat".into(),
                extensions: String::new(),
            },
        },
        ToRenderer::WsEvent {
            id: 10,
            event: WsEventMsg::Text("ola".into()),
        },
        ToRenderer::WsEvent {
            id: 10,
            event: WsEventMsg::Binary(vec![1, 2, 3]),
        },
        ToRenderer::WsEvent {
            id: 10,
            event: WsEventMsg::Closed {
                code: 1000,
                reason: "bye".into(),
                clean: true,
            },
        },
        ToRenderer::Stop,
        ToRenderer::Find(FindCmd::Open),
        ToRenderer::Find(FindCmd::Close),
        ToRenderer::Find(FindCmd::Query {
            query: "rush".into(),
            forward: true,
            step: false,
            case: true,
            word: false,
        }),
        ToRenderer::StorageData {
            id: 7,
            entries: vec![
                ("theme".into(), "dark".into()),
                ("token".into(), "abc".into()),
            ],
        },
        ToRenderer::PostMessage {
            data: "{\"ok\":true}".into(),
            origin: "https://child.example".into(),
            source_is_opener: false,
        },
        ToRenderer::SetOpener(true),
        ToRenderer::FilePicked {
            id: 99,
            files: vec![PickedFile {
                name: "hello.txt".into(),
                mime: "text/plain".into(),
                bytes: b"hello world".to_vec(),
                last_modified: 1_700_000_000_000,
            }],
        },
        ToRenderer::MediaRefused(7),
        ToRenderer::MediaState(MediaStateMsg {
            id: 7,
            ready_state: 4,
            duration: 1.5,
            current_time: 0.25,
            paused: false,
            ended: false,
            error: false,
            waiting_for_key: true,
            audible: false,
            file: None,
        }),
        ToRenderer::MediaState(MediaStateMsg {
            id: 8,
            ready_state: 1,
            duration: f64::INFINITY,
            current_time: 0.0,
            paused: true,
            ended: false,
            error: true,
            waiting_for_key: false,
            audible: true,
            file: Some(MediaFileMsg {
                load: 3,
                seeks: 2,
                seeking: true,
                loading: true,
                stalled: false,
                progress: true,
                buffered: vec![(0.0, 1.5), (4.0, 9.25)],
                size: Some((1920, 1080)),
                failure: 2,
            }),
        }),
        ToRenderer::Cdm(CdmReply::Done {
            req: 1,
            value: CdmValue::Text("{\"label\":\"\"}".into()),
        }),
        ToRenderer::Cdm(CdmReply::Done {
            req: 2,
            value: CdmValue::Status(KeyStatus::OutputRestricted),
        }),
        ToRenderer::Cdm(CdmReply::Failed {
            req: 3,
            error: CdmError::new(ErrorKind::NotSupported, "sem suporte"),
        }),
        ToRenderer::Cdm(CdmReply::Message {
            session: 4,
            message_type: MessageType::LicenseRequest,
            data: b"{\"kids\":[]}".to_vec(),
        }),
        ToRenderer::Cdm(CdmReply::KeyStatuses {
            session: 4,
            statuses: vec![
                (vec![1; 16], KeyStatus::Usable),
                (vec![2; 16], KeyStatus::Released),
            ],
            expiration: 1_700_000_000_000.0,
        }),
        ToRenderer::Cdm(CdmReply::Closed {
            session: 4,
            reason: CloseReason::ClosedByApplication,
        }),
        ToRenderer::MediaFrame {
            id: 7,
            w: 2,
            h: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        },
        ToRenderer::PlatformReply {
            id: 3,
            result: Ok(PVal::list([
                PVal::Null,
                true.into(),
                2.5.into(),
                "db".into(),
                vec![1u8, 2, 3].into(),
            ])),
        },
        ToRenderer::PlatformReply {
            id: 4,
            result: Err("QuotaExceededError".into()),
        },
        ToRenderer::PlatformEvent {
            name: "idb.versionchange".into(),
            data: PVal::list([1.0.into(), PVal::Null]),
        },
        ToRenderer::FullscreenChanged(false),
        ToRenderer::PermissionResult {
            id: 9,
            state: PermissionState::Denied,
        },
        ToRenderer::StartServiceWorker {
            url: "https://a.test/sw.js".into(),
            script: b"self.onfetch = null;".to_vec(),
        },
        ToRenderer::Print {
            id: 1,
            options: r#"{"paper":"A4"}"#.into(),
            job: PrintJob::Layout,
        },
        ToRenderer::Print {
            id: 2,
            options: "{}".into(),
            job: PrintJob::Thumb {
                page: 3,
                width: 240,
            },
        },
        ToRenderer::Print {
            id: 3,
            options: "{}".into(),
            job: PrintJob::Pdf {
                pages: "1-3".into(),
            },
        },
        ToRenderer::Print {
            id: 4,
            options: "{}".into(),
            job: PrintJob::Raster { page: 0, dpi: 300 },
        },
        ToRenderer::PrintEnd,
    ]
}

fn to_browser_samples() -> Vec<ToBrowser> {
    vec![
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::SetMediaKeys(Some(9)),
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::Load(MediaLoadMsg {
                url: "https://a.com/v.mp4".into(),
                load: 4,
                metadata_only: true,
                referrer: 1,
                sources: vec!["'self'".into(), String::new()],
                page: "https://a.com/".into(),
            }),
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedOpen,
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedAddBuffer {
                sb: 2,
                mime: "video/mp4; codecs=\"avc1.640028\"".into(),
            },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedAppend {
                sb: 2,
                data: vec![0, 0, 0, 8, b'f', b't', b'y', b'p'],
            },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedRemove {
                sb: 2,
                start: 0.0,
                end: f64::INFINITY,
            },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedAbort { sb: 2 },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedTimestampOffset {
                sb: 2,
                offset: -1.5,
            },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedAppendWindow {
                sb: 2,
                start: 1.0,
                end: f64::INFINITY,
            },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::ProtectedRemoveBuffer { sb: 2 },
        },
        ToBrowser::MediaCommand {
            id: 3,
            cmd: MediaCommandKind::MseSamples(vec![MseSampleMsg {
                key: 1,
                pts: 0.5,
                dts: 0.4,
                duration: 0.1,
                keyframe: true,
                data: vec![1, 2, 3],
                enc: Some(MseEncryptionMsg {
                    scheme: *b"cbcs",
                    kid: [7; 16],
                    iv: vec![1; 16],
                    subsamples: vec![(5, 32), (0, 16)],
                    crypt: 1,
                    skip: 9,
                }),
            }]),
        },
        ToBrowser::Cdm(CdmRequest::Access {
            req: 1,
            key_system: "org.w3.clearkey".into(),
            configs: "[]".into(),
        }),
        ToBrowser::Cdm(CdmRequest::CreateKeys {
            req: 2,
            keys: 1,
            key_system: "org.w3.clearkey".into(),
            config: "{}".into(),
        }),
        ToBrowser::Cdm(CdmRequest::SetServerCertificate {
            req: 3,
            keys: 1,
            cert: vec![1, 2],
        }),
        ToBrowser::Cdm(CdmRequest::GetStatusForPolicy {
            req: 4,
            keys: 1,
            min_hdcp_version: Some("1.4".into()),
        }),
        ToBrowser::Cdm(CdmRequest::CreateSession {
            keys: 1,
            session: 2,
            session_type: SessionType::PersistentLicense,
        }),
        ToBrowser::Cdm(CdmRequest::GenerateRequest {
            req: 5,
            session: 2,
            init_data_type: "cenc".into(),
            init_data: vec![0; 32],
        }),
        ToBrowser::Cdm(CdmRequest::Load {
            req: 6,
            session: 2,
            session_id: "abc".into(),
        }),
        ToBrowser::Cdm(CdmRequest::Update {
            req: 7,
            session: 2,
            response: b"{}".to_vec(),
        }),
        ToBrowser::Cdm(CdmRequest::Close { req: 8, session: 2 }),
        ToBrowser::Cdm(CdmRequest::Remove { req: 9, session: 2 }),
        ToBrowser::Cdm(CdmRequest::DestroyKeys { keys: 1 }),
        ToBrowser::Hello {
            version: VERSION,
            pid: 4242,
        },
        ToBrowser::Privileged(r#"{"op":"set","key":"appearance.theme","value":"light"}"#.into()),
        ToBrowser::Frames(FrameOut::Open {
            node: 7,
            gen: 1,
            name: "a".into(),
            source: FrameSource::Url("https://a.com/".into()),
            sandbox: Some(String::new()),
            allow: "fullscreen".into(),
            referrer_policy: 1,
        }),
        ToBrowser::Frames(FrameOut::Open {
            node: 7,
            gen: 2,
            name: String::new(),
            source: FrameSource::Inline {
                url: "about:srcdoc".into(),
                content_type: "text/html".into(),
                body: b"<p>".to_vec(),
            },
            sandbox: None,
            allow: String::new(),
            referrer_policy: 0,
        }),
        ToBrowser::Frames(FrameOut::Renamed {
            node: 7,
            name: "b".into(),
        }),
        ToBrowser::Frames(FrameOut::Close(7)),
        ToBrowser::Frames(FrameOut::Layout {
            opaque: true,
            capture: false,
            slots: vec![FrameSlot {
                node: 7,
                width: 300.0,
                height: 150.0,
                matrix: [1.0, 0.0, 0.0, 1.0, 8.0, -4.0],
                clip: IRect {
                    x: 8,
                    y: 0,
                    w: 300,
                    h: 146,
                },
                opaque: true,
            }],
        }),
        ToBrowser::Frames(FrameOut::Post {
            to: FrameRef::Node(7),
            target_origin: "*".into(),
            data: "{}".into(),
        }),
        ToBrowser::Frames(FrameOut::Port {
            to: 2,
            doc: 1,
            data: "{}".into(),
        }),
        ToBrowser::Frames(FrameOut::Target { seq: 5, node: 7 }),
        ToBrowser::Unhandled(Unhandled::Zoom(-120.0)),
        ToBrowser::Unhandled(Unhandled::Side { canceled: true }),
        ToBrowser::Frames(FrameOut::WheelUnused(Wheel::silent(100.0))),
        ToBrowser::Frames(FrameOut::Navigate {
            to: FrameRef::Id(ROOT_FRAME),
            url: "https://a.com/f".into(),
            replace: true,
            post: Some(PostBody {
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"a=1".to_vec(),
            }),
            gesture: true,
        }),
        ToBrowser::Frames(FrameOut::Focus {
            node: 7,
            enter: Some(true),
        }),
        ToBrowser::Frames(FrameOut::TabOut { back: false }),
        ToBrowser::Frames(FrameOut::WindowLoad { nav: 3 }),
        ToBrowser::Reader(r#"{"ready":true}"#.into()),
        ToBrowser::Devtools(r#"{"event":"Runtime.consoleAPICalled","data":{}}"#.into()),
        ToBrowser::Shot(ShotEvent::Picked {
            seq: 3,
            rect: Some([1.0, 2.0, 30.0, 40.0]),
        }),
        ToBrowser::Shot(ShotEvent::Picked { seq: 4, rect: None }),
        ToBrowser::Shot(ShotEvent::Begin {
            id: 7,
            width: 1200,
            height: 9000,
            top: 0,
            wanted: 40_000,
        }),
        ToBrowser::Shot(ShotEvent::Band {
            id: 7,
            width: 2,
            y: 1024,
            pixels: vec![1, 2, 3, 4],
        }),
        ToBrowser::Shot(ShotEvent::Done { id: 7, ok: true }),
        ToBrowser::Fetch {
            id: 1,
            req: FetchRequest {
                url: "https://a.com/api".into(),
                method: "POST".into(),
                headers: vec![("x-a".into(), "1".into())],
                body: Some(b"{}".to_vec()),
                mode: 3,
                credentials: 1,
                redirect: 0,
                cache: 2,
                referrer: Some("https://a.com/".into()),
                origin: Some("https://a.com".into()),
                destination: 5,
                referrer_policy: 3,
            },
        },
        ToBrowser::Fetch {
            id: 2,
            req: FetchRequest {
                url: "https://b.com/i.png".into(),
                method: "GET".into(),
                ..FetchRequest::default()
            },
        },
        ToBrowser::GetCode {
            id: 4,
            key: "RUSHBC03-ab-9".into(),
        },
        ToBrowser::PutCode {
            nav: 7,
            key: "RUSHBC03-ab-9".into(),
            code: vec![0, 255],
        },
        ToBrowser::GetCookie {
            id: 3,
            url: "https://a.com/".into(),
        },
        ToBrowser::SetCookie {
            url: "https://a.com/".into(),
            cookie: "x=1; Path=/".into(),
        },
        ToBrowser::Committed {
            nav: 2,
            url: "https://a.com/".into(),
            title: "Início".into(),
        },
        ToBrowser::Loaded { nav: 2 },
        ToBrowser::Title("Título".into()),
        ToBrowser::Url("https://a.com/#b".into()),
        ToBrowser::HistoryPush("https://a.com/next".into()),
        ToBrowser::HistoryGo(-2),
        ToBrowser::Open {
            url: "https://a.com/outra".into(),
            disposition: Disposition::Replace,
        },
        ToBrowser::Copy("copiado".into()),
        ToBrowser::Frame(Frame {
            seq: 1,
            input: 13,
            width: 4,
            height: 3,
            rects: vec![
                IRect {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 1,
                },
                IRect {
                    x: 3,
                    y: 2,
                    w: 1,
                    h: 1,
                },
            ],
            pixels: Some(vec![0xFF0000, 0x00FF00, 0x0000FF]),
            page_height: 3000.0,
            scroll_y: 120.0,
            page_width: 0.0,
            scroll_x: 0.0,
            paint_us: 900,
            videos: Vec::new(),
        }),
        ToBrowser::Frame(Frame {
            seq: 2,
            input: 0,
            width: 1000,
            height: 800,
            rects: vec![IRect {
                x: 0,
                y: 0,
                w: 1000,
                h: 800,
            }],
            pixels: None,
            page_height: 800.0,
            scroll_y: 0.0,
            page_width: 0.0,
            scroll_x: 0.0,
            paint_us: 0,
            videos: vec![
                VideoLayer {
                    id: 7,
                    dest: [10.0, -20.0, 640.0, 360.0],
                    clip: IRect {
                        x: 10,
                        y: 0,
                        w: 2,
                        h: 2,
                    },
                    overlay: Some(vec![0, 0x8000_0000, 0xFF11_2233, 0]),
                },
                VideoLayer {
                    id: 8,
                    dest: [0.0, 0.0, 1.0, 1.0],
                    clip: IRect {
                        x: 0,
                        y: 0,
                        w: 1,
                        h: 1,
                    },
                    overlay: None,
                },
            ],
        }),
        ToBrowser::Cursor("pointer".into()),
        ToBrowser::Hint(Some("dica".into())),
        ToBrowser::Hint(None),
        ToBrowser::HoverLink(Some("https://a.com/b".into())),
        ToBrowser::HoverLink(None),
        ToBrowser::Open {
            url: "https://c.com/".into(),
            disposition: Disposition::Background,
        },
        ToBrowser::Open {
            url: "https://d.com/".into(),
            disposition: Disposition::NewTab,
        },
        ToBrowser::Open {
            url: "https://popup.com/".into(),
            disposition: Disposition::Popup,
        },
        ToBrowser::OpenWindow {
            id: 3,
            url: "https://login.com/".into(),
            features: "width=500,height=600".into(),
            gesture: true,
        },
        ToBrowser::Panic("panicked at x.rs:1".into()),
        ToBrowser::ComposeArea {
            x: 1.0,
            y: -2.0,
            w: 3.0,
            h: 4.0,
        },
        ToBrowser::Open {
            url: "https://e.com/".into(),
            disposition: Disposition::NewWindow,
        },
        ToBrowser::Open {
            url: "https://e.com/".into(),
            disposition: Disposition::Foreground,
        },
        ToBrowser::WindowOp {
            id: 0,
            op: WindowOp::Close,
        },
        ToBrowser::WindowOp {
            id: 3,
            op: WindowOp::Focus,
        },
        ToBrowser::WindowOp {
            id: 3,
            op: WindowOp::Navigate("https://e.com/".into()),
        },
        ToBrowser::Reload,
        ToBrowser::Pong(77),
        ToBrowser::Typed(true),
        ToBrowser::Stats(PageStats {
            nodes: 10,
            parse_ms: 2,
            layout_ms: 3.5,
        }),
        ToBrowser::Captured {
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 4],
            report: "ok".into(),
        },
        ToBrowser::FetchStream {
            id: 2,
            req: FetchRequest {
                url: "https://a.com/s".into(),
                method: "GET".into(),
                ..FetchRequest::default()
            },
        },
        ToBrowser::StreamCancel(2),
        ToBrowser::WsOpen {
            id: 3,
            url: "wss://a.com/ws".into(),
            protocols: vec!["chat".into()],
        },
        ToBrowser::WsSend {
            id: 3,
            binary: false,
            data: b"hi".to_vec(),
        },
        ToBrowser::StreamAck {
            id: 9,
            bytes: 1 << 20,
        },
        ToBrowser::NextFrame(7),
        ToBrowser::WsClose {
            id: 3,
            code: 1000,
            reason: "done".into(),
        },
        ToBrowser::Find(FindNote::Seed("frase".into())),
        ToBrowser::Find(FindNote::Count {
            current: 2,
            total: 5,
            marks: vec![0, 700, 65535],
        }),
        ToBrowser::Form(FormState(vec![("checkbox|ok|1".into(), "1".into())])),
        ToBrowser::Favicon {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        },
        ToBrowser::SavePdf {
            filename: "contrato.pdf".into(),
            data: b"%PDF-1.7".to_vec(),
        },
        ToBrowser::Download {
            url: "https://a.com/file.zip".into(),
            filename: Some("file.zip".into()),
        },
        ToBrowser::Save(crate::SaveChunk {
            id: 3,
            first: true,
            last: false,
            filename: Some("notas.csv".into()),
            mime: "text/csv".into(),
            data: b"a,b".to_vec(),
        }),
        ToBrowser::GetStorage {
            id: 7,
            url: "https://a.com/app".into(),
        },
        ToBrowser::SetStorage {
            url: "https://a.com/app".into(),
            entries: vec![("k".into(), "v".into())],
        },
        ToBrowser::PostMessage {
            target_origin: "https://a.com".into(),
            data: "{\"hi\":1}".into(),
            source_url: "https://b.com/popup".into(),
            to_opener: true,
        },
        ToBrowser::PickFile {
            id: 99,
            accept: ".png,image/*".into(),
            multiple: true,
        },
        ToBrowser::Platform {
            id: 5,
            method: "idb.open".into(),
            args: PVal::list(["db".into(), 2.0.into()]),
        },
        ToBrowser::RequestPermission {
            id: 6,
            kind: PermissionKind::Notifications,
            prompt: true,
            gesture: false,
        },
        ToBrowser::Printed {
            id: 3,
            result: Ok(PrintOut {
                pages: 12,
                page_mm: (210.0, 297.0),
                width: 2,
                height: 1,
                data: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }),
        },
        ToBrowser::Printed {
            id: 4,
            result: Err("sem página".into()),
        },
    ]
}

#[test]
fn every_message_round_trips() {
    for m in to_renderer_samples() {
        let f = m.encode();
        assert_eq!(ToRenderer::decode(body(&f)).as_ref(), Ok(&m), "{m:?}");
    }
    for m in to_browser_samples() {
        let f = m.encode();
        assert_eq!(ToBrowser::decode(body(&f)).as_ref(), Ok(&m), "{m:?}");
    }
}

/// Cada tag é de uma variante só (frentes diferentes já escolheram a mesma
/// tag; o fio decodificaria a mensagem errada sem acusar).
#[test]
fn tags_are_unique_per_variant() {
    use std::collections::HashMap;
    let mut seen: HashMap<u8, std::mem::Discriminant<ToRenderer>> = HashMap::new();
    for m in to_renderer_samples() {
        let tag = body(&m.encode())[0];
        let d = std::mem::discriminant(&m);
        assert_eq!(
            *seen.entry(tag).or_insert(d),
            d,
            "ToRenderer: tag {tag} repetida ({m:?})"
        );
    }
    let mut seen: HashMap<u8, std::mem::Discriminant<ToBrowser>> = HashMap::new();
    for m in to_browser_samples() {
        let tag = body(&m.encode())[0];
        let d = std::mem::discriminant(&m);
        assert_eq!(
            *seen.entry(tag).or_insert(d),
            d,
            "ToBrowser: tag {tag} repetida ({m:?})"
        );
    }
}

#[test]
fn truncated_and_extended_messages_are_rejected() {
    for m in to_browser_samples() {
        let f = m.encode();
        let b = body(&f);
        for cut in 0..b.len() {
            assert!(
                ToBrowser::decode(&b[..cut]).is_err(),
                "{m:?} cortada em {cut}"
            );
        }
        let mut longer = b.to_vec();
        longer.push(0);
        assert!(ToBrowser::decode(&longer).is_err(), "sobra: {m:?}");
    }
    for m in to_renderer_samples() {
        let f = m.encode();
        let b = body(&f);
        for cut in 0..b.len() {
            assert!(ToRenderer::decode(&b[..cut]).is_err());
        }
    }
}

#[test]
fn hostile_fields_are_rejected() {
    // Retângulo fora do quadro.
    let bad = ToBrowser::Frame(Frame {
        seq: 1,
        input: 0,
        width: 10,
        height: 10,
        rects: vec![IRect {
            x: 5,
            y: 5,
            w: 6,
            h: 1,
        }],
        pixels: None,
        page_height: 0.0,
        scroll_y: 0.0,
        page_width: 0.0,
        scroll_x: 0.0,
        paint_us: 0,
        videos: Vec::new(),
    });
    assert!(ToBrowser::decode(body(&bad.encode())).is_err());
    // Retângulo vazio e soma de x+w que daria a volta em u32.
    for r in [
        IRect {
            x: 0,
            y: 0,
            w: 0,
            h: 1,
        },
        IRect {
            x: u32::MAX,
            y: 0,
            w: 2,
            h: 1,
        },
    ] {
        let bad = ToBrowser::Frame(Frame {
            seq: 1,
            input: 0,
            width: 10,
            height: 10,
            rects: vec![r],
            pixels: None,
            page_height: 0.0,
            scroll_y: 0.0,
            page_width: 0.0,
            scroll_x: 0.0,
            paint_us: 0,
            videos: Vec::new(),
        });
        assert!(ToBrowser::decode(body(&bad.encode())).is_err(), "{r:?}");
    }
    // Vídeo fora do quadro e mais camadas de vídeo que o teto.
    let layer = |x: u32| VideoLayer {
        id: 1,
        dest: [0.0, 0.0, 4.0, 4.0],
        clip: IRect {
            x,
            y: 0,
            w: 4,
            h: 4,
        },
        overlay: None,
    };
    for videos in [vec![layer(7)], vec![layer(0); MAX_VIDEO_LAYERS + 1]] {
        let bad = ToBrowser::Frame(Frame {
            seq: 1,
            input: 0,
            width: 10,
            height: 10,
            rects: vec![],
            pixels: None,
            page_height: 0.0,
            scroll_y: 0.0,
            page_width: 0.0,
            scroll_x: 0.0,
            paint_us: 0,
            videos,
        });
        assert!(ToBrowser::decode(body(&bad.encode())).is_err());
    }
    // Quadro maior que o teto.
    let bad = ToBrowser::Frame(Frame {
        seq: 1,
        input: 0,
        width: MAX_SIDE + 1,
        height: 1,
        rects: vec![],
        pixels: None,
        page_height: 0.0,
        scroll_y: 0.0,
        page_width: 0.0,
        scroll_x: 0.0,
        paint_us: 0,
        videos: Vec::new(),
    });
    assert!(ToBrowser::decode(body(&bad.encode())).is_err());
    // Injeção de cabeçalho e método que não é token. O codificador já pula o
    // cabeçalho ruim: aqui os bytes são trocados depois dele, como faria um
    // processo comprometido.
    for (method, hk, hv) in [
        ("GET", "x", "a\r\nHost: evil"),
        ("GET", "bad name", "v"),
        ("GE T", "x", "v"),
        ("", "x", "v"),
    ] {
        let m = ToBrowser::Fetch {
            id: 1,
            req: FetchRequest {
                url: "https://a.com/".into(),
                method: method.into(),
                headers: vec![("n".repeat(hk.len()), "u".repeat(hv.len()))],
                ..FetchRequest::default()
            },
        };
        let mut b = m.encode();
        for (good, bad) in [("n".repeat(hk.len()), hk), ("u".repeat(hv.len()), hv)] {
            let mut tagged = (good.len() as u32).to_le_bytes().to_vec();
            tagged.extend_from_slice(good.as_bytes());
            let at = b.windows(tagged.len()).rposition(|w| w == tagged).unwrap() + 4;
            b[at..at + bad.len()].copy_from_slice(bad.as_bytes());
        }
        assert!(
            ToBrowser::decode(body(&b)).is_err(),
            "{method:?} {hk:?} {hv:?}"
        );
    }
    // Enumeração fora da faixa.
    let m = ToBrowser::Fetch {
        id: 1,
        req: FetchRequest {
            url: "https://a.com/".into(),
            method: "GET".into(),
            destination: DESTINATION_MAX + 1,
            ..FetchRequest::default()
        },
    };
    assert!(ToBrowser::decode(body(&m.encode())).is_err());
    // Assinatura errada no Hello.
    let mut f = ToBrowser::Hello { version: 1, pid: 1 }.encode();
    f[5] ^= 0xFF;
    assert!(ToBrowser::decode(body(&f)).is_err());
    // Captura que anuncia mais pixels do que traz.
    let mut f = ToBrowser::Captured {
        width: 2,
        height: 2,
        pixels: vec![1, 2, 3, 4],
        report: String::new(),
    }
    .encode();
    f[5..9].copy_from_slice(&1000u32.to_le_bytes());
    assert!(ToBrowser::decode(body(&f)).is_err());
    // Superfície que não cabe no objeto anunciado.
    let m = ToRenderer::Resize {
        view: Viewport {
            width: 10.0,
            height: 10.0,
            scale: 1.0,
        },
        surface: Some(Surface {
            width: 100,
            height: 100,
            handle: 8,
            bytes: 100,
        }),
    };
    assert!(ToRenderer::decode(body(&m.encode())).is_err());
    // Escala absurda.
    let m = ToRenderer::Resize {
        view: Viewport {
            width: 10.0,
            height: 10.0,
            scale: 1000.0,
        },
        surface: None,
    };
    assert!(ToRenderer::decode(body(&m.encode())).is_err());
}

#[test]
fn hostile_protected_media_commands_are_rejected() {
    let cmd = |cmd| ToBrowser::MediaCommand { id: 1, cmd };
    for bad in [
        // Segmento vazio e acima do teto.
        cmd(MediaCommandKind::ProtectedAppend {
            sb: 1,
            data: Vec::new(),
        }),
        cmd(MediaCommandKind::ProtectedAppend {
            sb: 1,
            data: vec![0; MAX_PROTECTED_SEGMENT + 1],
        }),
        // Tipo vazio, com controle ou grande demais.
        cmd(MediaCommandKind::ProtectedAddBuffer {
            sb: 1,
            mime: String::new(),
        }),
        cmd(MediaCommandKind::ProtectedAddBuffer {
            sb: 1,
            mime: "video/mp4\r\nx".into(),
        }),
        cmd(MediaCommandKind::ProtectedAddBuffer {
            sb: 1,
            mime: "a".repeat(MAX_MIME + 1),
        }),
        // Tempos impossíveis.
        cmd(MediaCommandKind::ProtectedRemove {
            sb: 1,
            start: 5.0,
            end: 1.0,
        }),
        cmd(MediaCommandKind::ProtectedRemove {
            sb: 1,
            start: f64::NAN,
            end: 1.0,
        }),
        cmd(MediaCommandKind::ProtectedTimestampOffset {
            sb: 1,
            offset: f64::INFINITY,
        }),
        cmd(MediaCommandKind::ProtectedAppendWindow {
            sb: 1,
            start: -1.0,
            end: 2.0,
        }),
    ] {
        assert!(
            ToBrowser::decode(body(&bad.encode())).is_err(),
            "{}",
            format!("{bad:?}").chars().take(120).collect::<String>()
        );
    }
}

/// Gerador pseudoaleatório pequeno (xorshift), para não depender de crates.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn random_and_mutated_input_never_panics() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // Bytes aleatórios.
    for _ in 0..20_000 {
        let n = (rng.next() % 64) as usize;
        let b: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        let _ = ToBrowser::decode(&b);
        let _ = ToRenderer::decode(&b);
    }
    // Mensagens válidas com bytes trocados: decodificam ou dão erro, sem
    // pânico nem alocação gigante.
    let frames: Vec<Vec<u8>> = to_browser_samples()
        .iter()
        .map(ToBrowser::encode)
        .chain(to_renderer_samples().iter().map(ToRenderer::encode))
        .collect();
    for f in &frames {
        for _ in 0..400 {
            let mut b = f[4..].to_vec();
            let flips = 1 + rng.next() % 4;
            for _ in 0..flips {
                let i = (rng.next() as usize) % b.len();
                b[i] = rng.next() as u8;
            }
            let _ = ToBrowser::decode(&b);
            let _ = ToRenderer::decode(&b);
        }
    }
}

#[test]
fn framing_over_pipe() {
    let (mut r, mut w) = mem_pipe();
    let msgs = to_browser_samples();
    let writer = std::thread::spawn(move || {
        for m in &msgs {
            write_message(&mut w, &m.encode()).unwrap();
        }
    });
    let mut got = Vec::new();
    while let Some(b) = read_message(&mut r).unwrap() {
        got.push(ToBrowser::decode(&b).unwrap());
    }
    writer.join().unwrap();
    assert_eq!(got, to_browser_samples());
}

#[test]
fn framing_rejects_bad_lengths() {
    // Tamanho zero e acima do teto.
    for n in [0u32, MAX_MESSAGE as u32 + 1, u32::MAX] {
        let mut b: &[u8] = &n.to_le_bytes();
        assert!(read_message(&mut b).is_err(), "{n}");
    }
    // Prefixo cortado e corpo menor que o anunciado.
    let mut b: &[u8] = &[5, 0];
    assert!(read_message(&mut b).is_err());
    let mut b: &[u8] = &[5, 0, 0, 0, 1, 2];
    assert!(read_message(&mut b).is_err());
    // Fim limpo entre mensagens.
    let mut b: &[u8] = &[];
    assert!(read_message(&mut b).unwrap().is_none());
}

#[test]
fn mem_pipe_reports_broken_pipe() {
    let (r, mut w) = mem_pipe();
    drop(r);
    assert!(w.write_all(b"x").is_err());
}

#[test]
fn favicon_rejects_invalid_dimensions_or_length() {
    let zero = ToBrowser::Favicon {
        width: 0,
        height: 16,
        rgba: Vec::new(),
    }
    .encode();
    assert!(ToBrowser::decode(body(&zero)).is_err());

    let too_big = ToBrowser::Favicon {
        width: MAX_FAVICON_SIDE + 1,
        height: 16,
        rgba: vec![0; ((MAX_FAVICON_SIDE + 1) * 16 * 4) as usize],
    }
    .encode();
    assert!(ToBrowser::decode(body(&too_big)).is_err());

    let mismatch = ToBrowser::Favicon {
        width: 2,
        height: 2,
        rgba: vec![0; 12],
    }
    .encode();
    assert!(ToBrowser::decode(body(&mismatch)).is_err());
}

#[test]
fn prefs_reject_invalid_frame_rate_and_font_size() {
    let good = ToRenderer::Prefs(RendererPrefs {
        js: true,
        frame_rate: 120,
        ..RendererPrefs::default()
    });
    let frame = good.encode();
    assert_eq!(ToRenderer::decode(body(&frame)).unwrap(), good);
    let bad = ToRenderer::Prefs(RendererPrefs {
        frame_rate: 75,
        ..RendererPrefs::default()
    });
    assert!(ToRenderer::decode(body(&bad.encode())).is_err());
    let bad = ToRenderer::Prefs(RendererPrefs {
        min_font_size: 500.0,
        ..RendererPrefs::default()
    });
    assert!(ToRenderer::decode(body(&bad.encode())).is_err());
}

#[test]
fn screenshot_sizes_are_limited() {
    let begin = |width, height| {
        ToBrowser::Shot(ShotEvent::Begin {
            id: 1,
            width,
            height,
            top: 0,
            wanted: height,
        })
    };
    assert!(ToBrowser::decode(body(&begin(1920, 30_000).encode())).is_ok());
    for (w, h) in [
        (0, 10),
        (10, 0),
        (10, MAX_SHOT_HEIGHT + 1),
        (16_384, 32_767),
    ] {
        assert!(
            ToBrowser::decode(body(&begin(w, h).encode())).is_err(),
            "{w}x{h}"
        );
    }
    // Faixa que promete mais linhas do que traz.
    let mut e = crate::wire::Enc::new(81);
    e.u8(2);
    for v in [1u32, 100, 0, 512] {
        e.u32(v);
    }
    e.pixels_raw(&[0; 100]);
    assert!(ToBrowser::decode(body(&e.finish())).is_err());
}

#[test]
fn printed_pixels_must_match_dimensions() {
    let m = ToBrowser::Printed {
        id: 1,
        result: Ok(PrintOut {
            pages: 1,
            page_mm: (210.0, 297.0),
            width: 3,
            height: 1,
            data: vec![0; 8],
        }),
    };
    assert!(ToBrowser::decode(body(&m.encode())).is_err());
}

/// O que passa do limite é barrado antes de sair: o navegador encerraria o
/// processo da página. O `name` de um quadro carrega anúncios inteiros.
#[test]
fn oversized_messages_are_refused_before_sending() {
    let ok = |m: ToBrowser| m.accepted(&m.encode()).is_ok();
    let renamed = |n: usize| {
        ToBrowser::Frames(FrameOut::Renamed {
            node: 1,
            name: "a".repeat(n),
        })
    };
    assert!(ok(renamed(300 << 10)));
    assert!(!ok(renamed(1 << 20)));
    assert!(ok(ToBrowser::Copy("a".repeat(5 << 20))));
    assert!(!ok(ToBrowser::HistoryPush("a".repeat(3 << 20))));
    assert!(!ok(ToBrowser::Copy("a".repeat(70 << 20))));
}

#[test]
fn odd_headers_do_not_break_the_reader() {
    let mut headers: Vec<(String, String)> =
        (0..400).map(|i| (format!("x-{i}"), "v".into())).collect();
    headers.insert(0, ("nome com espaço".into(), "v".into()));
    headers.insert(0, ("x-longo".into(), "v".repeat(1 << 20)));
    let m = ToBrowser::Fetch {
        id: 1,
        req: FetchRequest {
            url: "https://a.com/".into(),
            method: "GET".into(),
            headers,
            ..FetchRequest::default()
        },
    };
    let ToBrowser::Fetch { req, .. } = ToBrowser::decode(&m.encode()[4..]).unwrap() else {
        panic!()
    };
    assert_eq!(req.headers.len(), 256);
    assert_eq!(req.headers[0].0, "x-0");
}

#[test]
fn hostile_find_and_form_notes_are_rejected() {
    let refused = |m: ToBrowser| ToBrowser::decode(body(&m.encode())).is_err();
    assert!(refused(ToBrowser::Find(FindNote::Count {
        current: 6,
        total: 5,
        marks: Vec::new(),
    })));
    let one = |k: String, v: String| ToBrowser::Form(FormState(vec![(k, v)]));
    assert!(refused(one("x".repeat(MAX_FORM_KEY + 1), "a".into())));
    assert!(refused(one("k".into(), "a".repeat(MAX_FORM_BYTES + 1))));
    // O teto é da soma, não de cada um.
    let half = "a".repeat(MAX_FORM_BYTES / 2 + 1);
    let two = vec![("a".into(), half.clone()), ("b".into(), half)];
    assert!(refused(ToBrowser::Form(FormState(two))));
    let many = vec![(String::new(), String::new()); MAX_FORM_FIELDS + 1];
    assert!(refused(ToBrowser::Form(FormState(many))));
}
