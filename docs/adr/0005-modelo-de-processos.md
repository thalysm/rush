# ADR 0005: Processo único com threads agora; multiprocesso com sandbox depois

- Status: aceito (provisório)
- Data: 2026-12-05

## Decisão

Fase atual: um processo. A interface fica numa thread e cada navegação roda numa
thread de carregamento. Panics do motor são capturados (`catch_unwind`) e viram uma
página de erro.

## Por que é aceitável agora

Sem JavaScript, o conteúdo não executa código arbitrário. A superfície de ataque é
o parsing (HTML/CSS/texto), feito em Rust seguro, sem `unsafe` no motor.

## Plano

Antes de integrar JavaScript (ADR 0004), separar:

- processo do navegador (interface, abas, perfil);
- processo(s) de conteúdo por site (parse, estilo, layout, script), com sandbox do SO
  (AppContainer/Job Objects no Windows, seccomp/namespaces no Linux, Seatbelt no macOS);
- serviço de rede.

O `Page` já é `Send` e o motor não depende da janela, o que facilita a mudança para IPC.
