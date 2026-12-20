# ADR 0013: WebGL 1 e 2 — rasterizador próprio por CPU

- Status: aceito
- Data: 2026-12-20

## Contexto

Páginas com `<canvas>` 3D (three.js, mapas, gráficos, jogos) chamam
`getContext('webgl')`/`'webgl2'`. Até aqui o Rush devolvia `null` e essas
páginas mostravam um retângulo vazio ou a mensagem "seu navegador não suporta
WebGL". O ADR 0006 manteve o desenho da página na CPU e pediu números medidos
antes de qualquer GPU; o ADR 0002 só aceita dependência externa nas bordas, com
justificativa; o ADR 0005 põe o conteúdo num processo isolado, onde um driver
de GPU é a maior superfície de ataque que se pode abrir.

Havia dois caminhos:

1. **wgpu** (Vulkan/DX12/Metal) por trás de uma tradução de GLSL ES para WGSL
   (naga), como fazem os navegadores com ANGLE.
2. **Backend próprio por CPU**: compilador de GLSL ES, máquina virtual de shaders
   e rasterizador, no mesmo espírito do `rush-paint`.

### Medição do wgpu

Sonda à parte (fora do repositório), `wgpu 31.0.1` + `pollster`, release, RTX
3050 no Windows 11: cria instância, adaptador, dispositivo, um pipeline de
triângulo, desenha 60 quadros 800x600 RGBA8 fora da tela e lê de volta cada um
(o que a composição no display list exigiria). Faixas de 3 a 4 execuções:

| Etapa                          | DX12          | Vulkan        |
|--------------------------------|---------------|---------------|
| Instância                      | 32–54 ms      | 288–533 ms    |
| Adaptador                      | 545–634 ms    | 10–660 ms     |
| Dispositivo                    | 131–205 ms    | 74–260 ms     |
| Pipeline                       | 7–21 ms       | 1–16 ms       |
| **Até o 1º quadro**            | **0,7–0,9 s** | **0,4–1,3 s** |
| 1º quadro (com leitura)        | 4,9–6,7 ms    | 2,2–23 ms     |
| Quadro estável (com leitura)   | 0,58–0,64 ms  | 0,54–1,45 ms  |
| Working set após o dispositivo | +130–145 MB   | +55–97 MB     |
| Memória privada após quadros   | +375–390 MB   | +260–290 MB   |

O binário da sonda tem 6,9 MB e puxa ~104 crates. Esses números são o piso: não
incluem o naga traduzindo shaders nem o processo de GPU separado que a sandbox
do ADR 0005 pediria.

### Medição do backend próprio

`cargo test -p rush-webgl --release medir -- --ignored --nocapture` (teste
`context::tests::medir`), mesma máquina (12 threads lógicas):

| Medida                                                          | Valor     |
|-----------------------------------------------------------------|-----------|
| Criar contexto 1280x800 (cor RGBA8 + profundidade)              | 0,04–0,7 ms |
| Memória do contexto 1280x800                                    | 7,8 MiB   |
| Com textura 256x256 + mipmaps                                   | 8,6 MiB   |
| `clear` de cor + profundidade 1280x800                          | 0,16 ms   |
| Apresentação (premultiplica, vira Y, ARGB)                      | 2,1 ms    |
| 12 triângulos texturizados, ~15% da tela                        | 3,2 ms    |
| 8192 triângulos, tela cheia, sem textura                        | 19 ms     |
| 8192 triângulos, tela cheia, textura trilinear                  | 56 ms     |

No navegador (build de desenvolvimento, `rush-webgl` com `opt-level = 3`):

- `bench/webgl/cube.html` (WebGL 2, cubo texturizado 640x480 com PNG e
  textura de canvas 2D com mipmaps): **6 ms por quadro** incluindo o JS.
- three.js r149 (`WebGLRenderer`, nó de toro `MeshStandardMaterial` com PBR,
  caixa Phong texturizada, chão Lambert; 6158 triângulos, 800x600): **74–84 ms
  por quadro**, ~12 fps. O PBR custa ~0,9 µs por fragmento.

## Decisão

**Backend próprio por CPU, sem dependências**, no crate novo `rush-webgl`:

- `glsl`: pré-processador, analisador e verificador de GLSL ES 1.00 e 3.00
  (mensagens no formato `ERROR: 0:N: ...` que as bibliotecas mostram), gerando
  código para uma máquina de registradores de 16 pistas (blocos 4x4 de
  fragmentos, com `dFdx`/`dFdy` por quad e fluxo de controle por máscara).
- `tex`: todos os formatos internos do ES 3.0 e os não-dimensionados do WebGL 1,
  desempacotamento (`UNPACK_*`), amostragem com mipmaps, cubo, 3D e arrays,
  comparação de profundidade, sRGB.
- `draw`: busca de atributos (inclusive instanciados e empacotados), montagem de
  primitivas, recorte, rasterização com regra topo-esquerda, testes de
  tesoura/estêncil/profundidade (cedo quando o shader não descarta), mistura,
  máscaras, múltiplos alvos. Quadros grandes são divididos em faixas
  horizontais rasterizadas em até 8 threads.
- `context`: a máquina de estados do WebGL 1/2 com a validação da especificação
  (erros GL, completude de textura e framebuffer, laços de realimentação,
  transform feedback, UBOs, consultas, samplers, VAOs, `readPixels` parcial).

O lado JS (`rush-webapi/src/webgl.js` + `webgl.rs`) enfileira as chamadas sem
retorno num vetor de números e manda o lote ao Rust junto com a próxima chamada
que devolve valor, que desenha ou que lê dados — uma travessia JS→Rust por
quadro na maioria das páginas. Na saída do runtime o contexto sujo é apresentado
como a imagem `__canvas:<id>`, o mesmo caminho do Canvas 2D (uma cópia: o
buffer de desenho vira ARGB premultiplicado).

Motivos:

- **Custo zero para quem não usa**: nada é criado antes de `getContext`. Criar
  o contexto custa menos de 1 ms e ~2,3 MiB num canvas 640x480; o wgpu custa
  0,4–1,3 s e +55–145 MB de working set só para existir, o que pesaria na
  primeira página com um gráfico 3D pequeno.
- **Sandbox**: o processo de conteúdo continua sem driver de GPU (ADR 0005).
- **Sem dependências** (ADR 0002) e determinístico: as capturas `--shot` dão
  os mesmos pixels em qualquer máquina, o que os testes usam.
- **Correção antes de velocidade**: o compilador e a validação são o grosso do
  trabalho de qualquer WebGL; um backend de GPU futuro reaproveita os dois.

Detecção honesta: o Rush diz quem é. `VENDOR` é `Rush`, `RENDERER` é
`Rush WebGL (CPU)` (`WEBGL_debug_renderer_info`: `Rush` / `Rush software
rasterizer`), `VERSION` é `WebGL 1.0 (OpenGL ES 2.0 Rush)`/`WebGL 2.0 (OpenGL
ES 3.0 Rush)`. `failIfMajorPerformanceCaveat: true` devolve `null`, porque um
rasterizador por software é exatamente esse caso. `antialias` é aceito mas o
contexto informa `antialias: false` (não há MSAA ainda); `MAX_SAMPLES` é 4 e
os renderbuffers multiamostra são resolvidos como uma amostra.

## Consequências

- Páginas WebGL funcionam (three.js nos dois renderizadores, WebGL 1 e 2), mas
  cenas pesadas ficam bem abaixo de 60 fps: o custo cresce com fragmentos ×
  tamanho do shader. Gráficos, mapas e cenas simples rodam bem; jogos e PBR em
  tela cheia não.
- Fica em aberto um backend de GPU (provavelmente wgpu num processo de GPU, como
  os outros navegadores fazem) quando houver medida mostrando páginas reais
  limitadas pela CPU. O `Context` foi separado do rasterizador (`draw`) para
  isso: o backend trocaria só `draw::raster`/`present`.
- Não implementados ainda: MSAA, texturas comprimidas (as extensões
  `WEBGL_compressed_texture_*` não são anunciadas), `OffscreenCanvas` e
  `ImageBitmap` como fonte, `KHR_parallel_shader_compile`, `OVR_multiview2`.
- `rush-webgl` compila com `opt-level = 3` no perfil de desenvolvimento, como o
  `rush-paint`: o rasterizador é laço quente e as capturas `--shot` usam o build
  de desenvolvimento.
