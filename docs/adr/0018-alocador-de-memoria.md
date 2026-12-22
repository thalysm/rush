# ADR 0018: Alocador de memória

- Status: aceito
- Data: 2026-12-22

## Contexto

O motor cria e solta milhões de blocos pequenos: objetos e textos do
JavaScript, nós, estilos e caixas. No Windows, o alocador padrão do Rust é o
`HeapAlloc` do processo. Medido no `rush-js` (melhor de nove rodadas), ele
respondia por metade do tempo de criar objetos, arrays e closures.

## Decisão

O executável `rush` usa o [mimalloc](https://github.com/microsoft/mimalloc)
(Microsoft, MIT), pelo crate `mimalloc` sem os recursos padrão, como
`#[global_allocator]`.

- Fica só em `apps/rush/src/main.rs`: nenhum crate do núcleo o conhece, e
  tirá-lo é apagar duas linhas. O exemplo `run` do `rush-js` também o usa, para
  medir o mesmo que a pessoa sente.
- A memória solta volta ao sistema na hora (`mi_option_purge_delay` em 0, no
  início do `main`). Vale também para os processos das páginas.
- Usa-se a v2, não a v3.
- É a segunda exceção ao "sem C" (a primeira é o que vem do próprio sistema):
  compila com o MSVC que o Rust já exige no Windows.

## Consequências

- Criar objetos, arrays e closures ficou de 1,5 a 2,5 vezes mais rápido.
- Memória de um artigo grande da Wikipédia parado (processo da página /
  processo principal, em MB): alocador do Windows 173 / 32; v2 com o atraso
  padrão 591; v2 devolvendo na hora 186 / 115; v3 223 / 249. Devolver na hora
  não mudou o tempo de abrir páginas de forma mensurável.
- O processo principal gasta mais memória do que com o alocador do Windows. É
  o preço conhecido desta escolha.
