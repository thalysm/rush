# Roadmap

Fases do plano original, com o estado atual.

## Feito (protótipo)

- Workspace em camadas, ADRs e documentação.
- Janela, abas verticais, histórico, barra de endereço com busca, modo compacto.
- Rede HTTP(S) com o TLS do sistema, `file://`, páginas `about:`.
- Motor próprio: HTML → DOM → CSS → cascata → layout (bloco, inline, listas,
  tabelas, flex) → rasterização com texto antisserrilhado.
- CSS moderno: aninhamento, `@layer`, cores `oklch`/`color-mix`, `calc()` com
  `infinity`, variáveis do Tailwind v4.
- Layout: flexbox completo (grow/shrink/basis, wrap, order, alinhamentos),
  grid (colunas `fr`/`auto-fill`, posicionamento por linha), `position`
  relative/absolute/fixed (sticky fica como relative), `z-index`, `opacity`, `overflow` com recorte,
  `aspect-ratio`, `translate`.
- Pintura: gradientes lineares e radiais, cantos arredondados, imagens
  (PNG/JPEG/GIF/WebP pelo adaptador, SVG pelo motor) e `object-fit`; imagens
  chegam depois do texto (ADR 0007).

## Em andamento: motor JavaScript próprio (ADR 0004)

- [x] Léxico e parser ES2024 completos (classes, campos privados, async,
  geradores, desestruturação, módulos, optional chaining). Lê os 248 arquivos
  de JS de atlastreino.com e tikritica.com (5,8 MB) sem erro.
- [ ] Parser mais rápido: hoje ~14 MB/s; o tempo está nas alocações. Arena
  para a AST e pré-análise de funções internas (compiladas sob demanda).
- [x] Bytecode (ops de 8 bytes, caches inline), VM de registradores/pilha,
  closures, classes, exceções com pilha, heap em arena com *shapes* e
  coletor mark-sweep; os 249 bundles dos dois sites compilam.
- [x] Biblioteca padrão, RegExp próprio, Promise, async, geradores, módulos ES,
  Proxy, BigInt, Intl (en-US e pt-BR próprios, os outros pelo ICU do Windows); 221/221 casos do subconjunto do test262.
- [x] DOM, eventos e Web APIs (`rush-webapi`, ADR 0011): tikritica (React) e
  atlastreino (Next.js) rodam sem erros com `--js` / `RUSH_JS=1`.
- [ ] Ligar o JS por padrão depois do isolamento por processo (ADR 0005).
- [ ] Memória do JS: tikritica ainda usa ~68 MB de heap; NaN-boxing de `Value`.
- [ ] `background-clip: text`, HTTP/2, `ReadableStream`.

## Fidelidade visual (meta: igual ao Chrome e ao Firefox)

- [x] Fontes web: `@font-face`, WOFF/WOFF2 com inflate e Brotli próprios,
  instâncias de fontes variáveis (`wght`, `opsz`), kerning por pares,
  escolha de face pelas regras do CSS Fonts 4 (ADR 0008).
- [x] Sombras (`box-shadow`, `text-shadow`), `filter`, `backdrop-filter`,
  opacidade de grupo e `transform` 2D completo (ADR 0009).
- [x] `letter-spacing`, `text-wrap: balance`, `line-height: normal` pelas
  métricas da fonte; linhas `auto` da grade esticam até a altura do contêiner.
- [ ] Moldagem de texto (ligaduras, `font-feature-settings`), raio por canto,
  `mix-blend-mode`, perspectiva 3D.
- [x] Transições e animações CSS, `:hover` incremental, rolagem suave e
  pintura incremental, cache de camadas, `mask-image` (ADRs 0006, 0010).
- [x] Rede: todos os métodos, CORS, cookies em disco, cache HTTP (ADR 0012).
- [ ] Rolagem suave e pintura incremental (ADR 0006).
- [ ] Comparação automática de capturas contra um navegador de referência.

## Próximo (em ordem sugerida)

1. **Compilar e medir**: baseline de memória e tempo contra Chrome e Firefox nas mesmas
   páginas (cenários da seção 12.2 do plano), com script em `tools/`.
2. **Rolagem e invalidação parcial** (ADR 0006).
3. **Formulários interativos** e área de transferência (colar na barra de endereço).
4. **Cookies e cache HTTP**, persistência de sessão e de histórico.
5. **Floats**.
6. **WPT**: rodar subconjuntos de HTML/CSS e publicar a matriz de compatibilidade.
7. **JavaScript** (ADR 0004) junto com **multiprocesso e sandbox** (ADR 0005).
