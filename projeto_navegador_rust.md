# Projeto de Navegador Independente em Rust
## Visão, requisitos, arquitetura inicial e instruções para implementação com Codex

**Status:** proposta inicial de arquitetura  
**Plataforma inicial sugerida:** Windows 11  
**Linguagem principal:** Rust  
**Objetivo:** desenvolver um navegador desktop independente, com arquitetura própria e foco em eficiência de memória, CPU e GPU, segurança e compatibilidade progressiva com a Web moderna.

---

## 1. Visão do produto

Construir um navegador desktop utilizável no dia a dia, com identidade e interface próprias, cuja arquitetura seja predominantemente escrita em Rust.

O projeto deve buscar:

- Baixo consumo de memória RAM.
- Baixo consumo de CPU quando ocioso e em segundo plano.
- Uso eficiente da GPU.
- Inicialização e navegação rápidas.
- Segurança por isolamento de processos e sandbox.
- Compatibilidade crescente com padrões e aplicações da Web.
- Código modular, testável e sustentável.
- Portabilidade planejada para Windows, Linux e macOS.

**Princípio fundamental:** ser escrito em Rust não garante, por si só, menor consumo. A eficiência deve ser demonstrada por medições reproduzíveis e comparações justas com navegadores de referência.

O projeto não deve sacrificar segurança, estabilidade ou compatibilidade apenas para apresentar números menores de RAM.

## 2. Objetivos e não objetivos

### 2.1 Objetivos

1. Criar uma aplicação de navegador desktop com interface própria.
2. Desenvolver, como objetivo arquitetural, um motor de navegador independente.
3. Implementar progressivamente HTML, DOM, CSS, layout, pintura e composição.
4. Integrar inicialmente um motor JavaScript maduro, em vez de tentar implementar imediatamente uma VM completa.
5. Projetar desde o início gerenciamento de recursos, isolamento e segurança.
6. Estabelecer testes de conformidade e benchmarks automatizados.
7. Manter uma arquitetura que permita substituir componentes sem reescrever todo o navegador.

### 2.2 Não objetivos iniciais

- Competir imediatamente em compatibilidade com Chrome, Firefox ou Safari.
- Implementar um JavaScript Engine próprio na primeira versão.
- Implementar todos os padrões da Web antes de disponibilizar um protótipo.
- Desenvolver sincronização em nuvem, loja de extensões ou contas de usuário antes de existir uma base estável.
- Otimizar RAM por meio de práticas que comprometam isolamento de sites ou segurança.

## 3. Estratégia de independência tecnológica

A arquitetura deve separar claramente:

1. **Browser Application:** interface, abas, histórico, favoritos, downloads, configurações e experiência do usuário.
2. **Browser Core:** ciclo de vida das abas, sessões, permissões, políticas, coordenação de processos e recursos.
3. **Browser Engine:** interpretação e execução de documentos e aplicações Web.
4. **Platform Layer:** integração com sistema operacional, janelas, entrada, GPU, áudio, vídeo e armazenamento.

O objetivo de longo prazo é não depender de Chromium/Blink, Gecko ou WebView2 como motor de renderização definitivo.

Isso não impede o uso de bibliotecas e componentes especializados. A independência deve ser avaliada pela arquitetura e pelo controle sobre o motor, não pela exigência artificial de que absolutamente todo código seja escrito do zero.

### 3.1 Avaliação do Servo

O Servo deve ser estudado como referência técnica e possível fundação temporária ou alternativa de implementação.

Antes de decidir sua adoção, o Codex deve:

- Consultar documentação e repositório oficiais atualizados.
- Verificar licença, maturidade, plataformas suportadas e APIs de embedding.
- Avaliar o estado real de HTML, CSS, JavaScript, Web APIs, GPU e multiprocessamento.
- Identificar limitações de integração em uma aplicação desktop independente.
- Comparar o custo de integrar Servo com o custo de desenvolver os componentes necessários.
- Documentar a decisão em um ADR (Architecture Decision Record).

Não assumir que Servo é um navegador completo pronto para produção. Também não assumir que desenvolver tudo do zero é automaticamente a melhor escolha.

## 4. Arquitetura conceitual

```text
Desktop Application
├── Window / UI
├── Tab Bar
├── Address Bar
├── Navigation Controls
├── Downloads UI
├── History / Bookmarks
└── Settings
       |
       v
Browser Core
├── Tab Manager
├── Session Manager
├── Navigation Controller
├── Permission Manager
├── Resource Manager
├── Process Manager
├── Download Manager
├── Profile Manager
└── Extension Manager (futuro)
       |
       +----------------------+
       |                      |
       v                      v
Network Service          Rendering Engine
├── DNS                  ├── HTML Parser
├── HTTP                 ├── DOM
├── TLS                  ├── CSS Parser
├── Cache                ├── Style Engine
├── Cookies              ├── Layout Engine
└── WebSockets            ├── Paint Engine
                          ├── Compositor
                          ├── GPU Backend
                          ├── JavaScript Runtime
                          └── Web APIs
       |
       v
Platform Layer
├── Windows
├── Linux (futuro)
└── macOS (futuro)
```

A arquitetura acima é conceitual. O desenho final de processos, threads, IPC e limites de segurança deve ser definido por ADRs e validado com protótipos.

## 5. Tecnologias candidatas

As tecnologias abaixo são candidatas, não decisões irreversíveis. O Codex deve verificar versões, compatibilidade, manutenção, licenças e adequação antes de fixar dependências.

| Área | Candidato | Papel |
|---|---|---|
| Linguagem principal | Rust | Aplicação, core e componentes do motor |
| Interface desktop | Slint ou egui | Interface nativa/desktop |
| GPU | wgpu | Abstração gráfica e renderização |
| HTML | html5ever | Parsing de HTML |
| CSS parsing | cssparser | Parsing de CSS |
| Seletores CSS | selectors | Matching de seletores |
| Layout | Taffy ou implementação própria | Box model, Flexbox e Grid |
| JavaScript | SpiderMonkey ou outro engine maduro | Execução JavaScript |
| Async runtime | Tokio | Operações assíncronas |
| HTTP | hyper e/ou reqwest, conforme necessidade | Networking |
| TLS | rustls, quando compatível com os requisitos | Segurança de transporte |
| Persistência | SQLite | Histórico, favoritos, configurações e metadados |
| Testes Web | Web Platform Tests | Conformidade com padrões |

### 5.1 Regras para seleção de dependências

- Não adicionar dependências sem justificar seu propósito.
- Verificar atividade de manutenção, licença e histórico de vulnerabilidades.
- Preferir bibliotecas maduras e com suporte às plataformas-alvo.
- Evitar duplicação de funcionalidades.
- Registrar decisões importantes em `docs/adr/`.
- Fixar versões de forma reproduzível e manter auditoria de dependências.
- Não integrar Chromium Embedded Framework, Electron ou WebView2 como motor definitivo.

### 5.2 Interface

A interface deve ser independente do motor de renderização.

Avaliar Slint e egui com um protótipo pequeno, considerando:

- Aparência nativa e consistência visual.
- Acessibilidade.
- DPI e escalonamento.
- Integração com janelas e sistema operacional.
- Consumo de memória.
- Facilidade de implementar abas, menus, diálogos e atalhos.
- Licenciamento para distribuição comercial, se aplicável.

Não escolher a interface apenas por popularidade.

## 6. Componentes do motor

### 6.1 HTML Parser e DOM

Responsabilidades:

- Tokenização e parsing de HTML.
- Construção e manutenção da árvore DOM.
- Tratamento de erros conforme as regras HTML.
- Nós de texto, elementos, atributos e comentários.
- APIs necessárias para manipulação via JavaScript.

### 6.2 CSS Parser e Style Engine

Responsabilidades:

- Parsing de folhas de estilo.
- Cascata, especificidade e herança.
- Seletores.
- Valores computados.
- Media queries.
- Pseudo-classes e pseudo-elementos.
- Recalcular estilos de forma incremental quando possível.

### 6.3 Layout Engine

Implementar progressivamente:

- Normal flow.
- Box model.
- Block e inline formatting.
- Posicionamento.
- Flexbox.
- Grid.
- Tabelas.
- Texto, fontes e métricas tipográficas.
- Overflow, scroll e stacking contexts.

Taffy pode ser avaliado como componente inicial, mas sua adoção não deve ser confundida com suporte completo ao layout da Web. O motor precisa tratar a integração com DOM, estilos, texto, posicionamento e demais regras.

### 6.4 Paint Engine e compositor

Responsabilidades:

- Converter a árvore de layout em operações de desenho.
- Renderizar texto, bordas, fundos, imagens e gradientes.
- Gerenciar camadas e invalidação.
- Atualizar somente regiões necessárias quando possível.
- Compor camadas.
- Integrar com GPU através de uma abstração como wgpu.
- Liberar recursos gráficos não utilizados.
- Tratar escalonamento, transparência e múltiplas janelas.

### 6.5 JavaScript e Web APIs

Integrar inicialmente um engine JavaScript maduro, com uma camada de integração própria para:

- DOM bindings.
- Eventos.
- Timers.
- Fetch.
- Promises e microtasks.
- Storage.
- Console.
- Canvas.
- WebAssembly.
- APIs de navegação.

A integração precisa respeitar segurança, isolamento de contexto e ciclo de vida dos documentos.

Um engine JavaScript próprio pode ser estudado futuramente, mas não deve bloquear o primeiro navegador funcional.

### 6.6 Networking

Implementar ou integrar componentes para:

- URL parsing.
- DNS.
- HTTP/1.1 e HTTP/2.
- HTTP/3 quando viável.
- TLS.
- Redirecionamentos.
- Cookies.
- Cache HTTP.
- Content encoding.
- WebSockets.
- Certificados e validação de cadeia.
- Downloads.
- Políticas de origem e CORS.

Não implementar criptografia própria. Utilizar bibliotecas reconhecidas e seguir as recomendações de segurança atuais.

## 7. Estratégia de processos, threads e segurança

O navegador deve ser projetado com isolamento desde o início.

Avaliar uma arquitetura multiprocessos com responsabilidades separadas, por exemplo:

- Processo principal/browser: interface, coordenação e estado global.
- Processo(s) de conteúdo: parsing, layout, JavaScript e execução de documentos.
- Serviço de rede: requisições e cache, conforme o desenho de segurança.
- Processo de GPU/composição, se necessário e viável.

A granularidade de processos deve equilibrar:

- Isolamento por site.
- Uso de memória.
- Custo de inicialização.
- Compartilhamento seguro de recursos.
- Recuperação após falha.
- IPC e serialização.
- Limites do sistema operacional.

Requisitos de segurança:

- Sandbox para conteúdo não confiável.
- Site isolation ou modelo equivalente fundamentado.
- Same-Origin Policy.
- CORS.
- Proteção contra acesso indevido a arquivos locais.
- Permissões explícitas para câmera, microfone, localização, notificações e outros recursos.
- Validação de certificados TLS.
- Proteção de dados sensíveis.
- Atualizações seguras.
- Política de Content Security Policy conforme suporte.
- Tratamento seguro de downloads e arquivos.
- Auditoria de dependências.

Não desabilitar sandbox nem relaxar isolamento para reduzir RAM.

## 8. Estratégia de eficiência

A eficiência deve ser uma característica mensurável e não apenas uma alegação de marketing.

### 8.1 Gerenciamento de abas

- Manter a aba ativa com prioridade de recursos.
- Reduzir trabalho de abas em segundo plano.
- Suspender timers e tarefas quando permitido pelas especificações e sem quebrar comportamento essencial.
- Descarregar documentos de abas inativas sob pressão de memória.
- Restaurar abas sob demanda.
- Preservar URL, histórico de navegação e, quando possível, estado de formulários e sessão.
- Oferecer política configurável de suspensão automática.

A suspensão deve considerar áudio, vídeo, downloads, chamadas, WebSockets, formulários e outras atividades que não podem ser interrompidas indiscriminadamente.

### 8.2 Memória

- Medir memória privada, compartilhada e memória gráfica separadamente.
- Controlar cache por orçamento de memória.
- Evitar cópias desnecessárias de buffers e imagens.
- Liberar recursos de documentos destruídos.
- Limitar crescimento de caches.
- Investigar fragmentação e alocações frequentes.
- Considerar pressão de memória do sistema operacional.
- Criar limites configuráveis sem introduzir instabilidade.

### 8.3 CPU

- Evitar polling desnecessário.
- Reduzir trabalho em abas ocultas.
- Usar operações assíncronas onde apropriado.
- Evitar repaints e relayouts desnecessários.
- Medir tarefas de fundo.
- Investigar contenção de locks e IPC excessivo.

### 8.4 GPU e energia

- Evitar renderização contínua quando não há mudanças.
- Usar invalidação e composição incremental.
- Reaproveitar recursos gráficos quando seguro.
- Medir uso de GPU e memória gráfica.
- Avaliar impacto energético em laptops.
- Oferecer fallback para hardware sem suporte adequado.

## 9. Funcionalidades do navegador

### 9.1 Essenciais

- Abas.
- Barra de endereço e pesquisa.
- Voltar, avançar e recarregar.
- Histórico.
- Favoritos.
- Downloads.
- Gerenciamento de cookies e dados de sites.
- Perfis.
- Restauração de sessão.
- Configurações.
- Permissões por site.
- Navegação privada.
- Gerenciador de tarefas.
- Página de erro e diagnóstico.
- Atualizador seguro.

### 9.2 Recursos posteriores

- Gerenciador de senhas.
- Sincronização.
- Extensões.
- DevTools.
- Tradução.
- Bloqueio de rastreadores.
- Leitor de PDF.
- Picture-in-picture.
- Acessibilidade avançada.
- Importação de dados de outros navegadores.

Recursos posteriores devem entrar somente quando a fundação de navegação, segurança e compatibilidade estiver estável.

## 10. Estrutura inicial do repositório

Estrutura sugerida, sujeita a ajustes depois dos primeiros ADRs:

```text
our-browser/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── README.md
├── LICENSE
├── apps/
│   └── desktop/
├── crates/
│   ├── browser/
│   ├── browser-core/
│   ├── tab-manager/
│   ├── session-manager/
│   ├── resource-manager/
│   ├── process-manager/
│   ├── permission-manager/
│   ├── networking/
│   ├── html-parser/
│   ├── dom/
│   ├── css-parser/
│   ├── style-engine/
│   ├── layout-engine/
│   ├── paint/
│   ├── compositor/
│   ├── gpu/
│   ├── javascript-runtime/
│   ├── web-apis/
│   ├── storage/
│   └── platform/
├── tests/
│   ├── unit/
│   ├── integration/
│   ├── rendering/
│   ├── security/
│   └── performance/
├── benchmarks/
├── docs/
│   ├── architecture/
│   ├── adr/
│   ├── security/
│   ├── performance/
│   └── roadmap/
└── tools/
```

Não é necessário criar todos os crates vazios no primeiro commit. A estrutura deve crescer conforme módulos reais surgirem.

## 11. Roadmap

### Fase 0 — Pesquisa e decisões arquiteturais

- Verificar o estado atual do Servo e das bibliotecas candidatas.
- Comparar opções de UI.
- Definir o primeiro modelo de processos.
- Definir estratégia de JavaScript.
- Definir licença e política de dependências.
- Registrar ADRs.
- Criar critérios de benchmark.

**Entrega:** documento de arquitetura e protótipo de viabilidade.

### Fase 1 — Aplicação desktop e navegação mínima

- Workspace Cargo.
- Janela principal.
- Barra de endereço.
- Abas.
- Navegação básica.
- Networking inicial.
- Histórico e sessões simples.
- Página interna de diagnóstico.

**Entrega:** aplicação desktop que navega e apresenta uma página básica, com o motor escolhido para o protótipo claramente identificado.

### Fase 2 — Motor de renderização inicial

- HTML parsing.
- DOM básico.
- CSS parsing.
- Cascata e estilos computados.
- Box model.
- Layout inicial.
- Texto, imagens e links.
- Paint e apresentação na janela.

**Entrega:** renderização de páginas simples sem depender de um navegador externo como motor definitivo.

### Fase 3 — Web interativa

- JavaScript integrado.
- DOM APIs.
- Eventos.
- Fetch.
- Timers.
- Cookies e Storage.
- Formulários.
- WebSockets.
- WebAssembly, conforme maturidade.

**Entrega:** aplicações Web simples e interativas funcionando.

### Fase 4 — Compatibilidade e recursos do navegador

- CSS moderno progressivo.
- Flexbox e Grid.
- Áudio e vídeo.
- Canvas e WebGL/WebGPU conforme viabilidade.
- Downloads.
- Favoritos.
- Perfis.
- Permissões.
- Navegação privada.

**Entrega:** navegador de uso experimental diário, com limitações documentadas.

### Fase 5 — Segurança, processos e performance

- Sandbox.
- Isolamento de sites.
- IPC robusto.
- Recuperação de processos.
- Gerenciamento adaptativo de memória.
- Suspensão de abas.
- Otimização de CPU/GPU.
- Testes de segurança.

**Entrega:** arquitetura robusta, com métricas e resultados reproduzíveis.

### Fase 6 — Compatibilidade e distribuição

- Web Platform Tests.
- Testes de sites reais.
- Testes de acessibilidade.
- Testes de estresse.
- Instalador e atualizador.
- Assinatura de binários.
- Linux e macOS.
- Documentação para usuários e desenvolvedores.

**Entrega:** versão beta distribuível, com matriz pública de compatibilidade e limitações conhecidas.

As fases não têm prazos fixos. A duração dependerá do nível de independência do motor e da compatibilidade desejada.

## 12. Testes e métricas

Criar uma suíte de testes desde o começo.

### 12.1 Conformidade

Usar o Web Platform Tests (WPT) e testes unitários próprios para acompanhar:

- HTML.
- DOM.
- CSS.
- Layout.
- JavaScript e Web APIs.
- Segurança.
- Networking.

Registrar resultados por categoria, versão e commit. Não declarar compatibilidade ampla com base em poucos sites de demonstração.

### 12.2 Benchmarks

Comparar com versões estáveis de Chrome e Firefox, sob as mesmas condições.

Cenários:

1. Navegador recém-iniciado, sem abas adicionais.
2. Uma página estática.
3. Dez abas com páginas representativas.
4. Trinta abas com páginas representativas.
5. Aplicação Web com JavaScript.
6. Vídeo em reprodução.
7. Página com animações e conteúdo gráfico.
8. Abas em segundo plano por período prolongado.
9. Pressão de memória.
10. Inicialização a frio e a quente.

Métricas:

- RAM privada por processo.
- Working set e memória compartilhada.
- Memória gráfica.
- CPU em repouso e durante navegação.
- Tempo de inicialização.
- Tempo até primeiro conteúdo renderizado.
- Tempo de carregamento.
- Taxa de quadros e fluidez.
- Consumo energético, quando mensurável.
- Falhas, travamentos e vazamentos.

Documentar hardware, sistema operacional, versões, configurações, rede, páginas utilizadas e metodologia. Não comparar números de memória sem esclarecer quais categorias foram contabilizadas.

### 12.3 Critérios de sucesso

- Cada otimização precisa de benchmark antes/depois.
- Nenhuma otimização pode desabilitar proteções de segurança.
- Resultados devem ser reproduzíveis.
- Regressões de compatibilidade devem ser detectadas por testes.
- Metas numéricas de RAM e desempenho devem ser estabelecidas depois de uma baseline confiável.

## 13. Princípios de engenharia

1. Rust como linguagem principal.
2. Módulos pequenos, com responsabilidades claras.
3. Interfaces bem definidas entre crates.
4. Erros tipados e tratamento explícito.
5. Concorrência segura e justificada.
6. Evitar abstrações prematuras.
7. Evitar comentários redundantes; documentar decisões e invariantes importantes.
8. Testes para parsing, layout, segurança e performance.
9. Logs estruturados e diagnóstico.
10. Dependências auditadas.
11. Nenhuma funcionalidade de segurança deve ser removida para facilitar um protótipo.
12. Não alegar suporte a padrões que não tenham testes.
13. Não criar um monólito de código.
14. Não implementar funcionalidades futuras sem necessidade demonstrada.

## 14. Instruções para o Codex

Este documento define a visão e os requisitos iniciais. Ele **não autoriza implementar todo o navegador em uma única execução**.

Trabalhe em etapas pequenas, verificáveis e compiláveis.

### Etapa inicial obrigatória

1. Inspecione o repositório e o ambiente existentes antes de modificar arquivos.
2. Se o repositório estiver vazio, inicialize o workspace.
3. Pesquise a documentação oficial atual das bibliotecas e projetos candidatos.
4. Verifique licenças, compatibilidade com Windows 11 e estado de manutenção.
5. Compare Servo como fundação com uma implementação própria progressiva.
6. Compare Slint e egui para a interface.
7. Avalie as opções de integração de JavaScript, incluindo SpiderMonkey.
8. Apresente ADRs para as principais decisões.
9. Proponha uma arquitetura executável mínima.
10. Implemente somente a primeira fatia vertical aprovada: aplicação desktop que abre, apresenta sua interface, aceita uma URL e demonstra o fluxo inicial de navegação ou renderização escolhido.
11. Execute `cargo fmt`, `cargo check` e os testes pertinentes.
12. Documente comandos para executar, testar e compilar.

### Regras de execução

- Não substituir o motor por Chromium, CEF, Electron ou WebView2 como solução definitiva.
- Não afirmar que o motor é próprio se estiver usando Servo ou outro engine externo.
- Não adicionar dezenas de dependências sem necessidade.
- Não criar módulos vazios apenas para preencher a estrutura.
- Não implementar um JavaScript Engine próprio nesta etapa.
- Não sacrificar sandbox, TLS ou validação de certificados.
- Não assumir que todas as APIs ou bibliotecas continuam iguais às versões conhecidas; verificar documentação atual.
- Não esconder limitações: documentar o que funciona, o que não funciona e o que ainda é protótipo.
- Não fazer uma grande reescrita sem explicar a motivação e o impacto.
- Manter o projeto compilável ao final de cada etapa.

### Entregáveis da primeira execução

- `README.md` com visão e instruções.
- Estrutura Cargo inicial.
- `docs/architecture/overview.md`.
- ADRs das decisões de engine, UI, JavaScript e processos.
- Protótipo mínimo executável.
- Testes básicos.
- Relatório curto com decisões, dependências, limitações e próximos passos.

### Formato do relatório ao concluir

O Codex deve informar:

1. O que inspecionou.
2. Decisões tomadas e justificativas.
3. Arquivos criados ou modificados.
4. Dependências adicionadas e licenças verificadas.
5. Comandos executados e seus resultados.
6. Como executar o projeto.
7. Limitações conhecidas.
8. Próxima etapa recomendada.

---

## 15. Referências técnicas para pesquisa

Consultar sempre as versões e documentações atuais:

- Rust: https://www.rust-lang.org/
- Servo: https://servo.org/
- Repositório Servo: https://github.com/servo/servo
- Web Platform Tests: https://web-platform-tests.org/
- wgpu: https://wgpu.rs/
- html5ever: https://github.com/servo/html5ever
- cssparser: https://github.com/servo/rust-cssparser
- Taffy: https://github.com/DioxusLabs/taffy
- Tokio: https://tokio.rs/
- SpiderMonkey: https://spidermonkey.dev/
- Slint: https://slint.dev/
- egui: https://www.egui.rs/

**Observação:** links são pontos de partida para pesquisa. O Codex deve verificar a documentação, o estado dos projetos, licenças e compatibilidade antes de escolher versões ou APIs.

---

## 16. Resultado esperado

O resultado final pretendido é um navegador desktop independente, predominantemente desenvolvido em Rust, com interface própria, motor de renderização controlado pelo projeto, JavaScript e Web APIs integrados, segurança multiprocessos e gerenciamento eficiente de recursos.

A prioridade é construir uma base tecnicamente sólida e evoluir com medições. O projeto deve preferir progresso verificável a promessas de compatibilidade ou desempenho ainda não demonstradas.
