# ADR 0016: DNS seguro, cookies por site e links sem rastreamento

- Status: aceito
- Data: 2026-12-22

## Contexto

O Rush já podia bloquear cookies de terceiros e mandar `Sec-GPC`. Faltavam três
proteções comuns: consultas de DNS cifradas, cookies de terceiros separados por
site (bloquear tudo quebra mais páginas) e tirar dos links os identificadores de
clique.

## Decisão

As três ficam no `rush-net`, em `NetPrefs`, e mudam com o navegador aberto. Vêm
desligadas. A janela privada liga as duas últimas; o nível rigoroso do
bloqueador liga a limpeza de links (e já bloqueava os cookies de terceiros).

### DNS sobre HTTPS (`doh.rs`)

- RFC 8484 com `GET`, pelo mesmo transporte HTTP/2 do resto, em conexões
  próprias. Consulta preenchida até 128 bytes (RFC 8467), sem `User-Agent`.
- `A` e `AAAA` juntas; `AAAA` só se há rota IPv6. O TTL da resposta vale no cache
  (30 s a 1 h).
- "Seguro": se o servidor falhar, demorar 2,5 s ou disser que o nome não existe,
  vale o DNS do sistema; três falhas seguidas o deixam de lado por 30 s. Um nome
  inexistente, portanto, também é perguntado à rede. "Só seguro": nunca cai para
  o sistema.
- O nome do próprio servidor é resolvido pelo sistema, e o TLS confere quem
  responde. Nomes locais (sem ponto, `.local`, `.lan`, `.home.arpa`...) nunca vão
  ao servidor.

### Cookies por site (`cookies.rs`)

- Cada cookie tem uma partição: vazia no comum, ou o site aberto
  (`https://exemplo.com`). Com o isolamento, o que um terceiro guarda fica na
  partição do site visitado e só volta nele. Limpar os dados de um site leva
  junto o que terceiros guardaram dentro dele.
- `Partitioned` (CHIPS) vale sempre, até com terceiros bloqueados, e exige
  `Secure`.
- Um `<iframe>` faz pedidos próprios, e neles quem pede é o site do quadro. Por
  isso o navegador anota em cada pedido o site aberto (`Request::top_site`), que
  decide a partição; sem quadro, a origem do pedido basta.

### Links (`tracking.rs`)

- Lista fechada de nomes (`utm_*`, `fbclid`, `gclid`...), alguns só em certos
  sites (`si` no YouTube). O resto do endereço não é reescrito.
- Vale ao abrir um endereço de outro site e em cada redirecionamento de navegação
  que troca de site. Dentro do mesmo site os parâmetros ficam.
- O menu do link ganha "Copiar link sem rastreamento" quando há o que tirar.

## Consequências

- Isolar cookies pode impedir o login com a conta de outro site feito em segundo
  plano; não há as exceções automáticas do Firefox.
- O nome do site ainda aparece no TLS (SNI): não há Encrypted Client Hello.
- Atrás de um proxy, quem resolve os nomes é o proxy.
