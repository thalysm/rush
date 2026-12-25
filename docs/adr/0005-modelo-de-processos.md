# ADR 0005: Um processo por página, com sandbox

- Status: aceito
- Data: 2026-12-05 (substitui "processo único com threads agora", da mesma data)

## Contexto

Com o JavaScript (ADR 0004) as páginas rodam código de terceiros. Um erro no
motor (parser, layout, VM) explorado por uma página não pode chegar ao perfil
(cookies, cache, disco) nem às outras abas, e uma página que trava ou cai não
pode levar o navegador junto.

## Decisão

Dois papéis, o mesmo executável:

- **Navegador** (`rush`): janela, abas, interface, composição dos quadros,
  rede (`rush-net`: conexões, TLS, CORS, cookies, cache em disco) e perfil.
  Busca o documento de cada navegação e escolhe o processo que o recebe.
- **Renderer** (`rush --renderer`): o documento de uma aba. HTML, CSS,
  estilo, layout, JS, animações, rolagem e pintura. Não tem rede, disco nem
  janela: pede tudo ao navegador pelo IPC.

```text
  navegador (rush.exe)                          renderer (rush.exe --renderer)
  ┌──────────────────────────┐   canos anônimos   ┌────────────────────────────┐
  │ janela, abas, interface  │ ── ToRenderer ──▶ │ Page, Live, PageJs (rush-js)│
  │ Host por aba ─ vigia     │ ◀── ToBrowser ─── │ IpcLoader (porta de rede)   │
  │ serviço de rede (24 thr.)│                   │ PageRaster                  │
  │ rush-net, perfil, cache  │ ◀═ seção (quadros) │ compõe raster + fixed      │
  └──────────────────────────┘                   └────────────────────────────┘
```

Crates:

| Crate | Papel | Dependências |
|---|---|---|
| `rush-ipc` (núcleo) | protocolo: mensagens, codificação, validação, enquadramento, cano em memória | nenhuma |
| `rush-sys` (adaptador) | criar o processo com sandbox, canos, memória compartilhada, memória por processo | `windows-sys` (só no Windows) |
| `apps/rush` | `host.rs` (lado do navegador), `renderer.rs` (o processo de página), `isolated.rs` (modo sem janela) | |

### Processos por site

- O site de um documento é esquema + domínio registrável
  (`https://www.atlastreino.com/x` → `https://atlastreino.com`, com a lista
  de sufixos públicos do `rush-net`).
- Cada aba tem o seu renderer. Navegar para o **mesmo site** reaproveita o
  processo; **outro site** cria um processo novo e o antigo é encerrado
  (o documento só é entregue depois de buscado, então a troca acontece com a
  resposta em mãos, depois de redirecionamentos).
- Abas não dividem processo, nem do mesmo site: o custo de um processo vazio
  é pequeno (ver medições) e uma aba que cai não leva outra junto.
- O processo é criado já no clique, em paralelo com a busca do documento
  (o custo da criação some atrás da rede).
- Fechar a aba encerra o processo. Aba em segundo plano: o renderer solta
  layout, raster e a seção de quadros; timers do JS rodam no máximo uma vez
  por segundo.

### Fluxo

| De → para | Mensagens |
|---|---|
| navegador → renderer | `Init` (JS ligado, `prefers-reduced-motion`), `Expect` (documento pedido à rede), `Commit` (documento buscado ou erro), `Resize` (viewport, escala e a seção de quadros), `Visibility`, `Input` (mouse, clique, roda, tecla, com número de sequência), `FrameAck`, `Ping`, `FetchDone`, `CookieValue`, `Capture` (modo sem janela), `Shutdown` |
| renderer → navegador | `Hello` (versão), `Fetch`, `GetCookie`, `SetCookie`, `Committed` (título), `Loaded`, `Title`, `Url` (`pushState`), `Frame`, `Cursor`, `HoverLink`, `Open` (navegar ou nova aba), `Reload`, `Pong`, `Stats`, `Captured` |

**Antes do documento.** O `Expect` sai junto com o pedido à rede. Se a página vai
para outro site, o processo dela nasce já nesse momento, em espera
(`TabContent::next`); se é o mesmo, a página atual continua na tela. Quem recebe
cria o ambiente de JavaScript enquanto espera. O `Commit` o aproveita se o
endereço e o número da navegação batem; num redirecionamento para outro
endereço, ele é refeito. O processo em espera só é usado pela navegação que o
criou, e a trava de origem continua valendo a partir do `Commit`.

**Rede.** O `IpcLoader` do renderer implementa `ResourceLoader`: cada
pedido (folhas, scripts, fontes, imagens, `fetch()`/XHR do JS) vira um `Fetch`
e a thread que pediu espera o `FetchDone`. Do lado do navegador, um grupo de 24
threads atende, até 512 pedidos em curso por renderer. Antes do `rush-net`
(que aplica CORS, cookies e cache):

- **Trava de origem:** o processo fica preso ao documento entregue no
  `Commit`. `origin` e `referrer` do pedido são reescritos para os do
  documento (o renderer não escolhe a própria origem); navegações e
  `Destination::Document` são recusados (quem navega é o navegador);
  `file:` só a partir de documentos `file:`; só `http`/`https`.
- **Cookies de `document.cookie`:** só da origem travada.
- **ORB pequeno:** resposta de outra origem em `no-cors` com JSON, ou
  HTML/XML com `nosniff`, chega vazia; resposta opaca de `fetch()` chega sem
  corpo. Assim um renderer comprometido não lê dados de outros sites pelo
  `<script src>`/`<img src>`.

**Quadros.** O navegador cria uma seção de memória (`CreateFileMapping`) do
tamanho do cartão da página (arredondado para cima em blocos de 256 px, para
redimensionar a janela não recriar a seção a cada quadro) e duplica o handle
para dentro do renderer, que o recebe no `Resize`. O renderer pinta no seu
`PageRaster` privado (rolagem por cópia, faixas, camadas; ADR 0010), compõe
raster + `position: fixed` na seção e manda `Frame` com o retângulo mudado.
O navegador copia só esse retângulo para a sua cópia da página e confirma
(`FrameAck`); até a confirmação o renderer não escreve na seção (um quadro
em voo, sem rasgos). A cópia do lado do navegador deixa a janela recompor a
interface por cima (barra lateral flutuante, pílula do link, aviso de queda)
sem pedir nada ao renderer. Fora do Windows os pixels do retângulo vão na
própria mensagem.

**Entrada.** O navegador manda a entrada já em px CSS do cartão. A roda vai
como deslocamento (animado para "dentes", direto para trackpad); a rolagem
roda inteira no renderer. O `Frame` diz qual a última entrada já refletida
(`input`), e a janela mede entrada → quadro na tela (medições do rodapé, em Desempenho).

### Protocolo (`rush-ipc`)

- Mensagem: `u32` de tamanho (little-endian) + tag + campos. Teto de 64 MiB
  por mensagem; tamanho 0 ou acima do teto é erro de enquadramento.
- `Hello` primeiro, com `RUSH` e a versão (`VERSION`); versão diferente
  encerra o processo.
- Tags reservadas por frente (cada mensagem nova pega a próxima livre e sobe
  `VERSION`): `ToRenderer` 26 `Cdm` (EME), 27 `PlatformReply`, 28
  `PlatformEvent`, 29 `FullscreenChanged`, 30 `PermissionResult`, 31
  `StartServiceWorker` (APIs de plataforma), 64 `Privileged` e 65 `Prefs`
  (configurações); `ToBrowser` 33 `Fullscreen`, 34 `Cdm`, 35 `Platform`, 36
  `RequestPermission`, 64 `Privileged`; 80 `Devtools` nos dois sentidos
  (ferramentas de desenvolvedor), 81 `Shot` (captura de tela) e
  `ToRenderer` 82 `Device` (tela imitada); 100 `Reader` (modo leitura) nos dois
  sentidos e `ToBrowser` 101 `SavePdf` (salvar o PDF aberto); 130 a 132
  `Dialog`, `UnloadGuard`, `BeforeUnload` (diálogos e aviso ao sair) nos dois
  sentidos; `ToBrowser` 155
  `Form` (o que foi preenchido, que volta na `Entry` ao navegar no histórico;
  senhas e `autocomplete="off"` não saem do renderer), 215 `StreamAck` (bytes de
  um corpo em fluxo que a página já consumiu). Dentro de
  `MediaCommand`, 14–21 são o MSE do caminho protegido (`ProtectedOpen` … `ProtectedAppendWindow`).
- Ferramentas de desenvolvedor: o painel é a página interna privilegiada
  `about:devtools`, num segundo renderer encaixado no cartão da aba. Ela fala
  com o navegador por `Privileged` (`op: "devtools"`); o navegador atende o
  que é dele (`Network.*`, `Pane.*`, `Storage.*` lido do perfil) e repassa o
  resto ao renderer inspecionado como `ToRenderer::Devtools` (JSON
  `{id, method, params}`). O agente responde com `ToBrowser::Devtools`
  (`{id, result|error}` ou `{event, data}`), que o navegador reanalisa e
  embrulha antes de entregar só ao renderer do painel. Nada disso passa pelo
  JS da página inspecionada; o console é guardado desde o começo da carga
  (até 1000 entradas por aba) e só sai do processo com o painel ligado.
- Depurador: parada, a página fica no meio do JS dela e o renderer roda um
  laço próprio sobre a mesma fila (`renderer/debug.rs`), que responde aos
  batimentos e ao painel (`Debugger.*`) e guarda o resto para depois.
  Navegar, parar, fechar o painel ou perder o navegador solta a página. Só
  os scripts carregados com o depurador ligado têm os pontos de parada
  (`rush-js/src/vm/debug.rs`); sem ele, nada muda no código gerado.
- Captura de tela (`rush-ipc/src/shot.rs`): o navegador congela a página,
  pergunta o elemento sob o ponteiro e pede uma faixa do documento; o
  renderer rasteriza em faixas de até 512 linhas, uma por volta do laço
  (o batimento continua sendo respondido), até 32 767 px de altura e
  120 MP. Recorte, PNG, área de transferência e disco ficam no navegador:
  o processo da página não alcança nenhum dos dois.
- Tudo tem teto: URL 2 MiB, texto 64 KiB, 256 cabeçalhos, corpo
  64 MiB − 1 MiB, 256 retângulos, lado da superfície 16384 px, nome de tecla
  64 bytes. Contagens são conferidas contra o que ainda resta na mensagem
  antes de alocar.
- Validação no recebimento: UTF-8, `bool` só 0/1, `f32` finitos e em faixa
  (coordenadas ±10⁶, escala 0,1–16), enumerações em faixa, nome de método e
  de cabeçalho como *token* HTTP, valor de cabeçalho sem CR/LF/NUL,
  retângulos não vazios e dentro do quadro, número de pixels igual à área,
  seção com bytes suficientes, nada sobrando no fim da mensagem.
- **O renderer é tratado como hostil:** mensagem que não decodifica, fora de
  ordem ou repetida (`Hello`) encerra o processo e a aba mostra o erro.

### Sandbox (Windows)

| Camada | O que faz |
|---|---|
| Token restrito | `CreateRestrictedToken` com `DISABLE_MAX_PRIVILEGE`; Administradores só para negar; SIDs restritivos {Users, Everyone, RESTRICTED, logon}: o acesso precisa passar também por eles, o que corta a pasta e o registro do usuário |
| Integridade baixa | rótulo *Low*: não escreve em nada de integridade média (perfil, documentos, temp do usuário), não manda mensagens para janelas de integridade maior |
| DACL padrão | objetos criados pelo renderer (threads, eventos) só para o usuário, RESTRICTED, a sessão e o SYSTEM: sem isso o token restrito não abre os próprios objetos |
| Job Object | `KILL_ON_JOB_CLOSE` (morre com o navegador), `DIE_ON_UNHANDLED_EXCEPTION`, 1 processo ativo, 1 GiB de memória, restrições de interface (área de transferência, átomos globais, handles de janelas alheias, desktop, configurações do sistema, sair do Windows) |
| Política de filhos | `PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY`: não cria processos |
| Handles | `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: só os dois canos são herdados |
| Mitigações | DEP, término na corrupção de heap, ASLR (bottom-up, alta entropia), *strict handle checks*, sem pontos de extensão (hooks, AppInit), **sem código dinâmico**, **só binários assinados pela Microsoft** além do próprio executável, sem fontes não-sistema no kernel, sem imagens remotas ou de integridade baixa. Se o sistema recusar o conjunto, cai para um conjunto básico e depois para nenhum (o relatório diz o que valeu) |
| Outros | criado suspenso, entra no Job antes de rodar; pasta de trabalho é a do sistema; caixas de erro do sistema desligadas |

`RUSH_SANDBOX_PROBE=1` faz o renderer testar de dentro, na captura, o que
consegue (ver medições). Comparado ao Chrome:

| Chrome (renderer) | Rush |
|---|---|
| token *lockdown* (SIDs restritivos só com NULL), integridade *untrusted* | token restrito com Users/Everyone (para ler fontes e DLLs do sistema), integridade baixa |
| AppContainer / LPAC: **sem rede**, sem sistema de arquivos | **falta**: o renderer ainda abre sockets (a sandbox não bloqueia a rede; quem passa as regras de origem é o navegador, mas um renderer comprometido poderia falar direto com a rede). Próximo passo: AppContainer sem capacidades |
| *win32k lockdown* (sem `user32`/`gdi32`) | **falta**: o executável importa `user32` (winit) e o renderer o carrega |
| broker de arquivos e fontes | fontes do sistema lidas direto do disco (permitido pelo token); fontes do usuário (`%LOCALAPPDATA%\Microsoft\Windows\Fonts`) não carregam |
| Job, mitigações, lista de handles, sem filhos | igual |
| site isolation com processos compartilhados por site e limite de processos | um processo por aba, troca por site; sem limite de processos |

Fora do Windows: processos separados, mesmo protocolo e mesmas regras de rede,
**sem sandbox** e sem memória compartilhada (pixels pelo cano). seccomp e
namespaces (Linux) e Seatbelt (macOS) ficam para depois.

`RUSH_NO_SANDBOX=1` cria os processos sem sandbox (diagnóstico).
`--single-process` (ou `RUSH_SINGLE_PROCESS=1`) roda cada renderer numa
thread do navegador, sobre um cano em memória, com o mesmo protocolo: serve
para comparar o custo do isolamento.

### Quadros (`<iframe>`)

Um `<iframe>` com endereço (`http`, `https`, `data:`, `blob:`) é **outro
renderer**, com a mesma sandbox e travado na origem dele. `srcdoc` e
`about:blank` continuam dentro do processo da página, que tem a mesma origem.
Um endereço `http` da mesma origem que responde com um documento vazio e sem
script também: o navegador confere a origem e o conteúdo antes de devolvê-lo
à página (`FrameIn::Here`), que o usa como um `about:blank` (bibliotecas de
login e de anúncios escrevem dentro de quadros assim).

- **Quem manda é o navegador** (`apps/rush/src/frames.rs`, uma árvore por
  aba). A página só diz "o elemento X quer a URL Y"; o navegador confere,
  busca e entrega o documento ao processo do quadro. O pai nunca recebe o
  HTML nem os pixels do filho. Mensagens na tag 110 (`FrameOut`, `FrameIn`).
- **Composição por buraco.** A página pinta o fundo, deixa a caixa do quadro
  transparente e segue desenhando o que vem por cima. O byte alto de cada
  pixel, só nessas caixas, guarda quanto do quadro aparece, e o navegador
  soma `página + transparência × quadro`. Ordem de empilhamento, recortes,
  cantos, opacidade e transformações saem certos. Página sem quadro não paga
  nada. Vale na janela, na captura de tela e no `--shot --isolated`.
- **Entrada.** O navegador acha o quadro sob o ponteiro; havendo algo
  desenhado por cima, a página diz onde caiu. Roda sem uso volta à página de
  fora, `Tab` entra e sai, e teclado, IME, cursor e menus seguem o foco.
- **Mensagens.** `postMessage` passa pelo navegador, que preenche `origin` e
  `source` e confere `targetOrigin`; uma `MessagePort` pode atravessar. De
  outra origem só se vê o que o HTML permite; o resto é `SecurityError`.
- **O que barra um quadro:** `X-Frame-Options`, `frame-ancestors`,
  `frame-src`/`child-src`, conteúdo misto, `file:` e páginas internas. O
  `sandbox` vale por inteiro (scripts, origem, formulários, janelas, topo).
  Um quadro só leva a página embora com gesto recente da pessoa nele.
- **Dados.** Cookies `SameSite` são retidos quando o quadro é de outro site, e
  armazenamento fica separado por site do topo. A partição dos cookies de
  terceiros também é a da página de cima, no documento do quadro e nos pedidos
  de dentro dele. Câmera, microfone e afins são negados em outra origem, a
  menos que `allow` os conceda.
- **Bloqueador** ([ADR 0014](0014-bloqueador.md)). O documento do quadro e os
  pedidos dele são julgados com a página de cima como primeira parte, e o que
  for barrado conta na aba. Quadro barrado fica vazio, sem processo. As regras
  cosméticas são as do domínio do quadro.
- **PDF** num quadro abre no leitor, dentro do processo do quadro.
- **Limites:** 24 quadros por aba e 6 níveis. Fora da tela o quadro solta a
  superfície. Um processo que cai mostra a área de erro no lugar dele, e a
  página continua. Fechar a aba encerra todos.
- **Testes:** `apps/rush/tests/frames.rs` conduz o binário (`rush --drive`)
  contra um servidor local visto como `127.0.0.1` e `localhost`.

### Quedas e travamentos

- **Queda:** o cano fecha; o navegador lê o código de saída e a aba mostra,
  desenhado pelo navegador, "Esta página travou", o motivo e um botão
  **Recarregar** (cria um processo novo). O resto do navegador segue.
- **Travamento:** um vigia manda `Ping` a cada segundo; sem `Pong` em
  `RUSH_HANG_MS` (padrão 10 s), a aba pergunta: esperar (mais um prazo) ou
  encerrar. Se a página volta sozinha, a pergunta some. Processos sem aba
  (Service Workers, impressão, `--shot --isolated`) são encerrados direto. Em `--single-process` não há como matar a
  thread: a aba é dada como perdida.
- **Protocolo violado:** o processo é encerrado na hora.
- **Memória:** acima de 1 GiB o Job nega a alocação, o processo cai e a aba
  mostra o erro.
- Páginas de teste: `about:crash` (exceção não tratada no renderer: sai na
  hora pelo Job, sem passar pelo relatório de erros do Windows, que seguraria
  o processo por segundos) e `about:hang` (laço infinito).
- `rush --selftest-crash <url>` derruba um renderer, trava outro e confere
  que um terceiro carrega `url`.

### Abas que dormem

Uma aba em segundo plano pode soltar o processo e recarregar, com a rolagem,
quando volta à tela. A regra fica em `sleep.rs` e quem aplica é
`app/naps.rs`. Os tetos seguem a memória do computador (1/8 dela, de 1 a
4 GB, e de 4 a 16 abas), ou o que estiver em Configurações → Desempenho, ou
`RUSH_MAX_BG_TABS` e `RUSH_MAX_MB`.

- **Nunca dorme** a aba com som ou vídeo tocando, algo digitado ou marcado e
  ainda não enviado (o renderer avisa com `Typed`), envio em curso, diálogo,
  cartão de login ou pergunta de permissão abertos, página em que a pessoa
  mexeu e que pede aviso antes de sair (`beforeunload`), ferramentas de
  desenvolvedor, impressão, ou de um site da lista
  "nunca adormecer". Uma janela aberta por outra e a que a abriu também
  esperam 10 minutos.
- **Só dorme se faltar memória** a que falou por WebSocket há menos de um
  minuto, a que ainda carrega e o par página/janela aberta mais antigo.
- Entre as outras, dorme primeiro a que está parada há mais tempo e gasta
  mais. Sem uso por uma hora, dorme mesmo com espaço de sobra.

Downloads são do processo do navegador e não dependem da aba. A lista de
campos preenchidos do histórico (`app/forms.rs`) sobrevive ao sono: quem manda
dormir pelo menu uma aba com um formulário pela metade o recebe de volta, menos
senhas, cartões e trechos editáveis fora de formulário. O que se digita com o
JavaScript desligado não conta nem volta.

### Processos do navegador

- **Um por perfil.** O segundo passa o que recebeu (endereços, "nova janela")
  ao primeiro por um cano nomeado, restrito ao mesmo usuário, e sai. Todas as
  janelas do perfil são deste processo.
- **A janela privada é outro processo**, com rede, cookies, cache, histórico e
  permissões só na memória; do perfil ele lê as configurações e os favoritos.
- **Queda do navegador:** `<perfil>/running` existe enquanto ele está aberto.
  Se está lá na partida, a sessão gravada volta (quem escolheu "continuar de
  onde parei") ou é oferecida. Na terceira queda seguida ela só é oferecida,
  porque a culpa pode ser de uma das abas.
- **Registro de falhas:** `<perfil>/crashes`, os 30 últimos: motivo, site (sem
  o endereço inteiro) e pilha. Nada é enviado, e a janela privada não grava.

### JavaScript ligado por padrão

Na janela, com renderers em processo, o JS fica **ligado**; `RUSH_JS=0`
desliga. Em `--single-process` fica desligado, a menos que `RUSH_JS=1` peça.

### Modo sem janela

- `rush --shot <url> <png> [w] [h] [--js]`: como antes, tudo no processo.
- `rush --shot ... --isolated`: a captura sai do renderer com sandbox, com
  a rede pelo navegador; o relatório traz o tempo de criação do processo, a
  sandbox aplicada e a memória dos dois processos.
- `rush --bench-scroll <url> [w] [h] [escala] --isolated`: rolagem pelo
  caminho da janela (entrada → renderer → seção → cópia no navegador).
- `rush --drive <url> <roteiro> [w] [h] --isolated [--js]`: conduz a página e
  os quadros por um roteiro (`apps/rush/src/isolated/drive.rs`).
- `--shot` e `--bench-scroll` aceitam `--single-process`.

## Medições

MEDICOES

## Consequências

- Uma página comprometida fica sem os privilégios do usuário e sem o perfil;
  cookies e cache só passam pelas regras do navegador.
- Cada aba custa um processo; abas em segundo plano soltam raster e layout.
- `ResourceLoader` ganhou implementações dos dois lados; APIs novas de rede
  na porta (por exemplo fluxos ou WebSocket) precisam de mensagens no
  protocolo para funcionar no renderer.

## Preenchimento e envio de formulário

As mensagens 120 (`Fill`, nos dois sentidos) e 121 (`NavigatePost`) seguem a mesma regra
dos cookies: a origem sai da trava do navegador, e a mensagem de uma navegação que já
acabou é descartada. `NavigatePost` só aceita os três tipos que um formulário manda; outro
encerra o processo. Detalhes no [ADR 0017](0017-cofre-de-senhas.md).

## Lacunas

- Rede não bloqueada na sandbox (AppContainer) e sem *win32k lockdown*.
- Linux e macOS sem sandbox.
- Um processo por aba, sem limite nem compartilhamento entre abas do mesmo site.
- Quadros: um processo por quadro, sem dividir entre quadros do mesmo site.
  Quadro `http` da mesma origem da página também é outro processo, a não
  ser que venha vazio: com conteúdo ou script, o `contentDocument` dele não
  é acessível (no Chrome é).
- Quadros na impressão e no PDF saem vazios; `--shot` sem `--isolated`
  continua a mostrar uma foto sem JS.
- Quadros não têm Service Worker, tela cheia, histórico na aba nem busca de
  "Localizar na página". `window.open` de um quadro abre a aba sem `opener`.
- Estilo inline só com `opacity: 0` é descartado mesmo com JS ligado (há
  animações de entrada que o motor não leva até o fim); com
  `visibility: hidden` ele é respeitado.
- Fontes instaladas só para o usuário não carregam no renderer.
