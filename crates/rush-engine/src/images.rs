//! Armazenamento LRU de imagens decodificadas (`48 MiB`), eviction em
//! segundo plano e re-decodificação sob demanda para o viewport.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rush_gfx::{DisplayItem, Image};
use rush_layout::{Images, Picture};

use crate::{picture_from_bytes_scaled, ImageDecoder, ImageRequest};

/// Orçamento padrão de bitmaps decodificados na página (48 MiB).
pub const IMAGE_LRU_BUDGET: usize = 48 << 20;

/// Teto por entrada para guardar bytes comprimidos em memória para
/// re-decodificação instantânea após eviction (2 MiB).
const MAX_RAW_ENTRY_BYTES: usize = 2 << 20;
/// Teto total de bytes comprimidos guardados no `ImageStore` (16 MiB).
const MAX_RAW_TOTAL_BYTES: usize = 16 << 20;

/// Metadados (e bytes comprimidos opcionais) de uma imagem no `ImageStore`.
#[derive(Clone, Debug)]
pub struct ImageMeta {
    pub url: String,
    pub referrer: Option<String>,
    pub content_type: String,
    pub raw: Option<Arc<[u8]>>,
    pub target_px: Option<(u32, u32)>,
    pub last_used: u64,
    pub decoded_bytes: usize,
    /// Quanto o bitmap ocupa quando está na memória.
    pub full_bytes: usize,
    /// O maior tamanho pedido por [`ImageStore::enlarge`].
    pub enlarged: (u32, u32),
}

impl ImageMeta {
    /// Decodificar de novo os bytes guardados ou, sem eles, buscar outra vez.
    fn task(&self, key: &str) -> Result<RestoreTask, ImageRequest> {
        match &self.raw {
            Some(raw) => Ok(RestoreTask {
                key: key.to_string(),
                url: self.url.clone(),
                referrer: self.referrer.clone(),
                content_type: self.content_type.clone(),
                raw: raw.clone(),
                target_px: self.target_px,
            }),
            None => Err(ImageRequest {
                key: key.to_string(),
                url: self.url.clone(),
                referrer: self.referrer.clone(),
                target_px: self.target_px,
                lazy: false,
                initiator: "",
            }),
        }
    }
}

/// Imagem buscada e decodificada pronta para entrar no [`ImageStore`].
#[derive(Clone, Debug)]
pub struct FetchedImage {
    pub key: String,
    pub url: String,
    pub referrer: Option<String>,
    pub content_type: String,
    pub raw: Option<Arc<[u8]>>,
    pub target_px: Option<(u32, u32)>,
    pub picture: Picture,
    /// O arquivo, quando é uma animação (`picture` é o primeiro quadro).
    pub animated: Option<Arc<[u8]>>,
}

/// Tarefa de re-decodificação em segundo plano a partir dos bytes comprimidos em cache.
#[derive(Clone, Debug)]
pub struct RestoreTask {
    pub key: String,
    pub url: String,
    pub referrer: Option<String>,
    pub content_type: String,
    pub raw: Arc<[u8]>,
    pub target_px: Option<(u32, u32)>,
}

impl RestoreTask {
    /// Decodifica a imagem fora da thread principal.
    pub fn decode(self, decoder: &dyn ImageDecoder) -> Result<FetchedImage, ImageRequest> {
        if let Some(picture) =
            picture_from_bytes_scaled(&self.raw, &self.content_type, Some(decoder), self.target_px)
        {
            Ok(FetchedImage {
                animated: decoder.is_animated(&self.raw).then(|| self.raw.clone()),
                key: self.key,
                url: self.url,
                referrer: self.referrer,
                content_type: self.content_type,
                raw: Some(self.raw),
                target_px: self.target_px,
                picture,
            })
        } else {
            Err(ImageRequest {
                key: self.key,
                url: self.url,
                referrer: self.referrer,
                target_px: self.target_px,
                lazy: false,
                initiator: "",
            })
        }
    }
}

/// As imagens desenhadas maiores do que os bitmaps que têm, e o tamanho (px da
/// tela) em que aparecem. Cada uma é decodificada no tamanho da primeira caixa
/// que a pede; outra caixa, um fundo no tamanho natural, `cover`, o zoom ou a
/// densidade da tela podem querer mais.
pub fn undersized<'a>(
    lists: impl IntoIterator<Item = &'a [DisplayItem]>,
    images: &Images,
    scale: f32,
) -> Vec<(String, (u32, u32))> {
    let mut small: HashMap<*const Image, (u32, u32)> = HashMap::new();
    for it in lists.into_iter().flatten() {
        let DisplayItem::Image { rect, image, .. } = it.picture() else {
            continue;
        };
        let (w, h) = (rect.w * scale, rect.h * scale);
        // Um pixel de sobra é só arredondamento.
        if w <= image.width as f32 + 1.0 && h <= image.height as f32 + 1.0 {
            continue;
        }
        let need = small.entry(Arc::as_ptr(image)).or_default();
        *need = (need.0.max(w.ceil() as u32), need.1.max(h.ceil() as u32));
    }
    if small.is_empty() {
        return Vec::new();
    }
    let vector = |p: &Picture| p.svg_meet || p.ratio_only;
    images
        .iter()
        .filter(|(_, p)| {
            let (w, h) = (p.image.width as f32, p.image.height as f32);
            vector(p) || w + 1.0 < p.width || h + 1.0 < p.height
        })
        .filter_map(|(k, p)| Some((k.to_string(), *small.get(&Arc::as_ptr(&p.image))?)))
        .collect()
}

/// Gerenciador LRU de bitmaps decodificados com eviction por orçamento
/// (`48 MiB` por padrão) e limpeza completa em segundo plano.
#[derive(Debug)]
pub struct ImageStore {
    budget: usize,
    clock: u64,
    raw_bytes: usize,
    entries: HashMap<String, ImageMeta>,
    /// Imagens na tela ou perto dela ([`ImageStore::plan_restore`]): não
    /// saem para dar lugar a outras.
    needed: HashSet<String>,
}

impl Default for ImageStore {
    fn default() -> Self {
        Self::new(IMAGE_LRU_BUDGET)
    }
}

impl ImageStore {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            clock: 0,
            raw_bytes: 0,
            entries: HashMap::new(),
            needed: HashSet::new(),
        }
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Muda o orçamento (a captura da página inteira precisa de todas as
    /// imagens ao mesmo tempo). Reduzir vale a partir do próximo descarte.
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// Bytes atualmente decodificados em `images` (somando os bitmaps vivos).
    pub fn decoded_bytes(images: &Images) -> usize {
        images.values().map(|p| p.image.bytes()).sum()
    }

    /// Insere uma imagem buscada (com metadados e bytes comprimidos) e aplica
    /// o orçamento LRU em `images`.
    pub fn insert_fetched(&mut self, item: FetchedImage, images: &mut Images) {
        let tick = self.next_tick();
        let decoded_bytes = item.picture.image.bytes();

        let mut enlarged = (0, 0);
        if let Some(old) = self.entries.remove(&item.key) {
            enlarged = old.enlarged;
            if let Some(r) = &old.raw {
                self.raw_bytes = self.raw_bytes.saturating_sub(r.len());
            }
        }

        let raw = item.raw.filter(|r| {
            r.len() <= MAX_RAW_ENTRY_BYTES && self.raw_bytes + r.len() <= MAX_RAW_TOTAL_BYTES
        });
        if let Some(r) = &raw {
            self.raw_bytes += r.len();
        }

        self.entries.insert(
            item.key.clone(),
            ImageMeta {
                url: item.url,
                referrer: item.referrer,
                content_type: item.content_type,
                raw,
                target_px: item.target_px,
                last_used: tick,
                decoded_bytes,
                full_bytes: decoded_bytes,
                enlarged,
            },
        );
        // Longe da tela e sem lugar: fica só o arquivo. Entrar expulsaria
        // outra, que voltaria a ser pedida, e assim sem fim.
        let far = !self.needed.is_empty() && !self.needed.contains(&item.key);
        if far
            && !images.contains_key(item.key.as_str())
            && Self::decoded_bytes(images) + decoded_bytes > self.budget
        {
            if let Some(m) = self.entries.get_mut(&item.key) {
                m.decoded_bytes = 0;
            }
            return;
        }
        images.insert(item.key.into_boxed_str(), item.picture);
        self.evict_to_budget(images);
    }

    /// Insere um `Picture` já decodificado (útil em testes ou imagens avulsas).
    pub fn insert_decoded(&mut self, key: &str, pic: Picture, images: &mut Images) {
        self.insert_fetched(
            FetchedImage {
                key: key.to_string(),
                url: key.to_string(),
                referrer: None,
                content_type: String::new(),
                raw: None,
                target_px: None,
                picture: pic,
                animated: None,
            },
            images,
        );
    }

    /// Marca uma chave como recém-usada (LRU).
    pub fn touch(&mut self, key: &str) {
        if let Some(m) = self.entries.get_mut(key) {
            self.clock = self.clock.wrapping_add(1);
            m.last_used = self.clock;
        }
    }

    /// Marca todas as chaves visíveis como recém-usadas.
    pub fn touch_visible<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        for k in keys {
            self.touch(k);
        }
    }

    /// Descarta os bitmaps decodificados menos recentemente usados até caber
    /// no orçamento (`48 MiB`), preservando os metadados e bytes comprimidos.
    /// As que estão perto da tela ficam.
    /// Retorna quantas imagens foram descartadas.
    pub fn evict_to_budget(&mut self, images: &mut Images) -> usize {
        let mut total = Self::decoded_bytes(images);
        let mut evicted = 0;
        while total > self.budget {
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| images.contains_key(k.as_str()) && !self.needed.contains(*k))
                .min_by_key(|(_, m)| m.last_used)
                .map(|(k, _)| k.clone());
            let Some(key) = victim else {
                break;
            };
            if let Some(pic) = images.remove(key.as_str()) {
                total = total.saturating_sub(pic.image.bytes());
                evicted += 1;
            }
            if let Some(m) = self.entries.get_mut(&key) {
                m.decoded_bytes = 0;
            }
        }
        evicted
    }

    /// Descarta todos os bitmaps decodificados de imagens gerenciadas (ex.: aba
    /// em segundo plano), mantendo os metadados e bytes comprimidos para
    /// re-decodificar ao voltar.
    pub fn evict_all(&mut self, images: &mut Images) -> usize {
        let mut evicted = 0;
        for (k, m) in self.entries.iter_mut() {
            if images.remove(k.as_str()).is_some() {
                evicted += 1;
            }
            m.decoded_bytes = 0;
        }
        // Também remove qualquer bitmap de imagem não-canvas que tenha entrado
        // fora do `ImageStore`.
        let extra: Vec<Box<str>> = images
            .keys()
            .filter(|k| !k.starts_with("__canvas:") && !k.starts_with("__video:"))
            .cloned()
            .collect();
        for k in extra {
            if images.remove(&k).is_some() {
                evicted += 1;
            }
        }
        evicted
    }

    /// Re-decodifica as chaves pedidas a partir dos bytes comprimidos em cache.
    /// Retorna `(redecodificadas, faltantes_para_buscar)`.
    pub fn restore_keys(
        &mut self,
        keys: &[String],
        decoder: &dyn ImageDecoder,
        images: &mut Images,
    ) -> (usize, Vec<ImageRequest>) {
        let mut redecoded = 0;
        let mut missing = Vec::new();
        for key in keys {
            if images.contains_key(key.as_str()) {
                self.touch(key);
                continue;
            }
            let Some(meta) = self.entries.get(key) else {
                continue;
            };
            if let Some(raw) = &meta.raw {
                let target = meta.target_px;
                let ct = meta.content_type.clone();
                let raw = raw.clone();
                if let Some(pic) = picture_from_bytes_scaled(&raw, &ct, Some(decoder), target) {
                    let bytes = pic.image.bytes();
                    let tick = self.next_tick();
                    if let Some(m) = self.entries.get_mut(key) {
                        m.last_used = tick;
                        m.decoded_bytes = bytes;
                    }
                    images.insert(key.clone().into_boxed_str(), pic);
                    redecoded += 1;
                    continue;
                }
            }
            missing.push(ImageRequest {
                key: key.clone(),
                url: meta.url.clone(),
                referrer: meta.referrer.clone(),
                target_px: meta.target_px,
                lazy: false,
                initiator: "",
            });
        }
        if redecoded > 0 {
            self.evict_to_budget(images);
        }
        (redecoded, missing)
    }

    /// Alguma das `keys` está na tela ou perto dela?
    pub fn needs_any(&self, keys: &HashSet<String>) -> bool {
        self.needed.is_empty() || keys.iter().any(|k| self.needed.contains(k))
    }

    /// Pede de novo, maior, uma imagem que aparece em `need` px e foi
    /// decodificada para menos (ver [`undersized`]). Uma vez por tamanho, e só
    /// para as que estão perto da tela.
    pub fn enlarge(
        &mut self,
        key: &str,
        need: (u32, u32),
    ) -> Option<Result<RestoreTask, ImageRequest>> {
        if !self.needed.contains(key) {
            return None;
        }
        let meta = self.entries.get_mut(key)?;
        let had = meta.enlarged;
        if had.0 >= need.0 && had.1 >= need.1 {
            return None;
        }
        meta.enlarged = (had.0.max(need.0), had.1.max(need.1));
        meta.target_px = Some(meta.enlarged);
        Some(meta.task(key))
    }

    /// Planeja a restauração sem decodificar na thread principal: devolve
    /// `(tarefas_para_decodificar_em_thread, faltantes_para_buscar)`.
    /// `keys` vem da mais para a menos importante: as que couberem no
    /// orçamento ficam na memória até a próxima chamada, e as outras esperam.
    pub fn plan_restore(
        &mut self,
        keys: &[String],
        images: &Images,
    ) -> (Vec<RestoreTask>, Vec<ImageRequest>) {
        let mut tasks = Vec::new();
        let mut missing = Vec::new();
        let mut used = 0;
        self.needed.clear();
        for key in keys {
            let size = match images.get(key.as_str()) {
                Some(p) => p.image.bytes(),
                None => self.entries.get(key).map_or(0, |m| m.full_bytes),
            };
            if used > 0 && used + size > self.budget {
                continue;
            }
            used += size;
            self.needed.insert(key.clone());
            if images.contains_key(key.as_str()) {
                self.touch(key);
                continue;
            }
            let Some(meta) = self.entries.get(key) else {
                continue;
            };
            match meta.task(key) {
                Ok(t) => tasks.push(t),
                Err(r) => missing.push(r),
            }
        }
        (tasks, missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Image;

    struct FakeDecoder;
    impl ImageDecoder for FakeDecoder {
        fn decode(&self, bytes: &[u8]) -> Option<Image> {
            // Formato mínimo nos testes: [w_hi, w_lo, h_hi, h_lo]
            if bytes.len() < 4 {
                return None;
            }
            let w = u16::from_be_bytes([bytes[0], bytes[1]]) as u32;
            let h = u16::from_be_bytes([bytes[2], bytes[3]]) as u32;
            Some(Image::from_rgba8(w, h, &vec![255u8; (w * h * 4) as usize]))
        }
    }

    fn fake_raw(w: u16, h: u16) -> Arc<[u8]> {
        let mut v = Vec::with_capacity(4);
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        Arc::from(v)
    }

    #[test]
    fn default_budget_is_48_mib() {
        let store = ImageStore::default();
        assert_eq!(store.budget(), 48 << 20);
    }

    #[test]
    fn lru_evicts_oldest_when_over_budget_and_redecodes() {
        // Orçamento de 1000 bytes; cada imagem 10x10 = 400 bytes.
        let mut store = ImageStore::new(1000);
        let mut images = Images::new();
        for k in ["a", "b", "c"] {
            let pic = Picture {
                svg_meet: false,
                ratio_only: false,
                image: Arc::new(Image::from_rgba8(10, 10, &vec![1u8; 400])),
                width: 10.0,
                height: 10.0,
            };
            store.insert_fetched(
                FetchedImage {
                    key: k.into(),
                    url: format!("https://example.test/{k}.png"),
                    referrer: None,
                    content_type: "image/png".into(),
                    raw: Some(fake_raw(10, 10)),
                    target_px: Some((10, 10)),
                    picture: pic,
                    animated: None,
                },
                &mut images,
            );
        }
        // 3 * 400 = 1200 > 1000 -> "a" deve ter sido descartada, "b" e "c" ficam.
        assert!(!images.contains_key("a"));
        assert!(images.contains_key("b"));
        assert!(images.contains_key("c"));
        assert!(ImageStore::decoded_bytes(&images) <= 1000);

        // Re-decodifica "a" sob demanda: agora "b" (LRU) deve sair.
        let (redecoded, missing) = store.restore_keys(&["a".into()], &FakeDecoder, &mut images);
        assert_eq!(redecoded, 1);
        assert!(missing.is_empty());
        assert!(images.contains_key("a"));
        assert!(!images.contains_key("b"));
        assert!(images.contains_key("c"));
    }

    /// Mercado Livre: o logotipo `lazy` foi decodificado na altura da caixa
    /// ainda sem imagem (o `padding`) e apareceu esticado, borrado.
    #[test]
    fn an_image_shown_larger_than_it_was_decoded_is_decoded_again() {
        struct Sized;
        impl ImageDecoder for Sized {
            fn decode(&self, bytes: &[u8]) -> Option<Image> {
                FakeDecoder.decode(bytes)
            }
            fn dimensions(&self, bytes: &[u8]) -> Option<(u32, u32)> {
                self.decode(bytes).map(|i| (i.width, i.height))
            }
        }
        let size = |target| {
            let raw = fake_raw(400, 200);
            let p = picture_from_bytes_scaled(&raw, "image/png", Some(&Sized), target).unwrap();
            (p.image.width, p.image.height)
        };
        // Cobre a caixa; o lado que não se sabe não conta; nunca aumenta.
        assert_eq!(size(Some((100, 10))), (100, 50));
        assert_eq!(size(Some((100, 100))), (200, 100));
        assert_eq!(size(Some((100, 1600))), (100, 50));
        assert_eq!(size(Some((900, 900))), (400, 200));

        let mut store = ImageStore::default();
        let mut images = Images::new();
        let raw = fake_raw(400, 200);
        let picture =
            picture_from_bytes_scaled(&raw, "image/png", Some(&Sized), Some((40, 20))).unwrap();
        let item = FetchedImage {
            key: "a".into(),
            url: "a".into(),
            referrer: None,
            content_type: "image/png".into(),
            raw: Some(raw),
            target_px: Some((40, 20)),
            picture,
            animated: None,
        };
        store.insert_fetched(item, &mut images);
        store.plan_restore(&["a".to_string()], &images);
        let shown = |images: &Images, w: f32| {
            let rect = rush_gfx::Rect::new(0.0, 0.0, w, w / 2.0);
            vec![DisplayItem::Image {
                rect,
                clip: rect,
                radii: Default::default(),
                image: images["a"].image.clone(),
                alpha: 1.0,
            }]
        };
        let find = |images: &Images, w: f32, scale: f32| {
            undersized([shown(images, w).as_slice()], images, scale)
        };
        assert!(find(&images, 40.0, 1.0).is_empty());
        assert_eq!(find(&images, 40.0, 1.5), [("a".to_string(), (60, 30))]);
        // Mais do que o arquivo tem: vai até onde dá, e não insiste.
        let (key, need) = find(&images, 900.0, 1.0).remove(0);
        let task = store.enlarge(&key, need).unwrap().unwrap();
        assert!(store.enlarge(&key, need).is_none());
        store.insert_fetched(task.decode(&Sized).unwrap(), &mut images);
        assert_eq!(
            (images["a"].image.width, images["a"].image.height),
            (400, 200)
        );
        assert!(find(&images, 900.0, 1.0).is_empty());
        assert!(store.enlarge(&key, need).is_none());
    }

    #[test]
    fn what_is_near_the_screen_is_not_traded_for_what_is_far() {
        // Cabem duas de 400 bytes; a página tem quatro, "a" e "b" na tela.
        let mut store = ImageStore::new(1000);
        let mut images = Images::new();
        let item = |k: &str| FetchedImage {
            key: k.into(),
            url: k.into(),
            referrer: None,
            content_type: "image/png".into(),
            raw: Some(fake_raw(10, 10)),
            target_px: None,
            picture: Picture {
                svg_meet: false,
                ratio_only: false,
                image: Arc::new(Image::from_rgba8(10, 10, &vec![1u8; 400])),
                width: 10.0,
                height: 10.0,
            },
            animated: None,
        };
        let order: Vec<String> = ["a", "b", "c", "d"].map(String::from).into();
        store.plan_restore(&order, &images);
        for k in ["c", "d", "a", "b"] {
            store.insert_fetched(item(k), &mut images);
        }
        // Com os tamanhos conhecidos, só as duas primeiras são guardadas, e
        // pedir de novo não muda mais nada.
        for _ in 0..3 {
            let (tasks, missing) = store.plan_restore(&order, &images);
            assert!(missing.is_empty());
            for t in tasks {
                let got = t.decode(&FakeDecoder).unwrap();
                store.insert_fetched(got, &mut images);
            }
        }
        store.insert_fetched(item("e"), &mut images);
        assert!(images.contains_key("a") && images.contains_key("b"));
        assert!(!images.contains_key("e"));
        assert!(store.plan_restore(&order, &images).0.is_empty());
        assert!(!store.needs_any(&["e".to_string()].into()));
    }

    #[test]
    fn visibility_false_evicts_all_and_visibility_true_recovers() {
        let mut store = ImageStore::new(IMAGE_LRU_BUDGET);
        let mut images = Images::new();
        let pic = Picture {
            svg_meet: false,
            ratio_only: false,
            image: Arc::new(Image::from_rgba8(8, 8, &vec![2u8; 256])),
            width: 8.0,
            height: 8.0,
        };
        store.insert_fetched(
            FetchedImage {
                key: "hero".into(),
                url: "https://example.test/hero.png".into(),
                referrer: None,
                content_type: "image/png".into(),
                raw: Some(fake_raw(8, 8)),
                target_px: Some((8, 8)),
                picture: pic,
                animated: None,
            },
            &mut images,
        );
        // Canvas deve sobreviver à eviction de segundo plano.
        images.insert(
            "__canvas:1".into(),
            Picture {
                svg_meet: false,
                ratio_only: false,
                image: Arc::new(Image::from_rgba8(2, 2, &[3u8; 16])),
                width: 2.0,
                height: 2.0,
            },
        );

        let evicted = store.evict_all(&mut images);
        assert_eq!(evicted, 1);
        assert!(!images.contains_key("hero"));
        assert!(images.contains_key("__canvas:1"));

        // Ao voltar para Visibility(true), re-decodifica "hero" do cache comprimido.
        let (redecoded, missing) = store.restore_keys(&["hero".into()], &FakeDecoder, &mut images);
        assert_eq!(redecoded, 1);
        assert!(missing.is_empty());
        assert!(images.contains_key("hero"));
    }
}
