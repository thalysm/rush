# ADR 0014: Bloqueador de anúncios e rastreadores próprio

- Status: aceito
- Data: 2026-12-21

## Contexto

Bloquear anúncios e rastreadores é o que mais economiza rede, CPU e memória
nos sites de notícias. O Rush não tem extensões, então o bloqueador precisa
vir com o navegador. As listas mantidas pela comunidade (EasyList, EasyPrivacy,
uBlock Origin) têm licença própria (GPLv3, CC BY-SA) e não podem entrar num
repositório MPL.

## Decisão

### Motor (`rush-filter`, sem dependências)

- Lê a sintaxe do Adblock Plus com as extensões mais usadas do uBlock Origin:
  regras de rede (`||`, `|`, `^`, `*`, `/regex/`, `domain`/`from`, `to`,
  `third-party`, tipos, `important`, `badfilter`, `match-case`, `popup`,
  `generichide` e afins, `@@`) e cosméticas `##` e `#@#`. O que não entende
  (scriptlets, cosméticas procedurais, `redirect`, `csp`) é contado como pulado,
  nunca aproximado.
- Cada regra vai para **um** índice: o token mais raro do padrão, o domínio de
  destino (`||dominio^`) ou o domínio de origem (`domain=`). Regex entram pelos
  literais obrigatórios. Só o que sobra é testado sempre.
- Regras cosméticas genéricas são indexadas por classe e id. O renderer manda
  só os hashes das classes e ids que existem na página.
- As expressões regulares têm motor próprio com limite de passos: uma lista
  por URL é dado não confiável.

### Onde decide

O processo **navegador** decide, com a URL do documento que ele mesmo conhece
(`Lock`), e não com o que o renderer diz. Passam pela conferência os pedidos da
página, workers e service workers, cada redirecionamento, WebSocket, mídia
carregada pelo sistema e pop-ups. O renderer recebe só o CSS cosmético, que entra na cascata
como folha do **usuário** (`Stylesheet::user`, `!important` vence o do autor).

### Listas

- Nada vem no repositório nem no instalador. As listas são baixadas do endereço
  oficial quando a pessoa liga o bloqueador, guardadas em
  `<perfil>/filters/` e atualizadas pelo prazo que cada uma declara (`! Expires`).
- Níveis: **desligado** (o de fábrica), **padrão** (EasyList, EasyPrivacy, EasyList
  Portuguese e os filtros do uBlock Origin) e **rigoroso** (mais incômodos, avisos de
  cookies e sites perigosos, e bloqueia cookies de terceiros). Também aceita listas
  por URL (`https`).
- `about:welcome` pergunta; `about:settings` muda; o painel do cadeado desliga por
  site.

## Medições

Conjunto padrão de 21/12/2026: 124 724 regras de rede e 32 305 cosméticas em
7,0 MB; leitura 229 ms e índice 86 ms (numa thread à parte); cerca de 11 µs por
pedido; CSS de uma página em 0,15 ms. No conjunto rigoroso (136 762 + 80 589
regras): 9,7 MB e 13 µs. `cargo test -p rush-filter --release -- --ignored` repete
com listas baixadas à mão.

## Consequências

- A navegação não espera as listas: até o índice ficar pronto, nada é bloqueado.
- Sites que exigem scriptlets (anti-bloqueio, YouTube) não são cobertos.
