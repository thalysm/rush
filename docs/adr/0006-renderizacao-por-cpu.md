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

1. ~~Invalidação parcial: redesenhar só a região alterada (`present_with_damage`).~~
   Feito (ADR 0010): raster persistente da página, dano por retângulo.
2. ~~Rolagem por cópia de pixels, repintando só a faixa nova.~~ Feito (ADR 0010):
   0,8 ms por quadro rolando o atlastreino.com.
3. ~~Cache de bitmaps de camadas.~~ Feito (ADR 0010): `rush-paint` guarda, num cache
   por thread com LRU (64 MiB, entradas paradas há 3 s saem; `release_cache()` ao
   minimizar), o conteúdo já filtrado das camadas vivas e os grupos de itens pintados
   por cima delas, achados por um hash dos itens. Um quadro do Ken Burns do
   tikritica.com passou de ~53 ms (9,7 quadros/s, 51% de CPU) para ~6 ms (59 quadros/s,
   20% de CPU), com resultado idêntico a uma pintura nova.
4. Backend `wgpu` opcional, só se as medições mostrarem ganho em animação ou vídeo.
