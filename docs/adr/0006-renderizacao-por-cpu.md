# ADR 0006: Rasterização por CPU primeiro; GPU como otimização medida

- Status: aceito (provisório)
- Data: 2026-12-05

## Decisão

O `rush-paint` rasteriza por software direto no buffer da janela (`softbuffer`).

## Motivos

- Inicializar GPU (`wgpu`) custa dezenas de MB de memória de driver e tempo de inicialização.
- Para páginas de documento estáticas, a CPU é suficiente. Só se redesenha quando algo muda.
- Funciona igual em qualquer máquina, inclusive VMs sem aceleração.

## Próximos passos

1. Invalidação parcial: redesenhar só a região alterada (`present_with_damage`).
2. Rolagem por cópia de pixels, repintando só a faixa nova.
3. Compositor por camadas. Backend `wgpu` opcional, só se as medições mostrarem ganho
   em animação ou vídeo.
