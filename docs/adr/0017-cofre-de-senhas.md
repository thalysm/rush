# ADR 0017: Cofre de senhas, preenchimento e importação

- Status: aceito
- Data: 2026-12-22

## Contexto

O Rush precisa guardar senhas e endereços, preenchê-los e trazer favoritos e
histórico de quem vem de outro navegador. São os dados mais sensíveis do
perfil, e quem pede para usá-los é o processo da página, o que mais apanha.

## Decisão

### O cofre (`rush-vault`)

Um arquivo por perfil, `cofre.bin`:

```text
"RUSHVLT1" | tam. da chave embrulhada | chave embrulhada (DPAPI)
nonce (12) | marca do GCM (16) | conteúdo (AES-256-GCM)
```

- A chave é aleatória (`BCryptGenRandom`) e fica embrulhada pela DPAPI do
  usuário do Windows. A cifra é o AES-GCM da CNG. Nada de criptografia própria.
- O cabeçalho entra na autenticação e cada gravação usa um nonce novo.
- Gravação: arquivo temporário, relido e decifrado, e só então trocado de lugar.
  Se falhar, o anterior continua valendo.
- Arquivo que não abre nunca é apagado: o cofre diz que está danificado e a
  primeira gravação guarda o antigo com outro nome.
- Não há cópia de segurança automática: ela manteria viva uma senha que a pessoa
  apagou.
- Sem DPAPI (fora do Windows) o cofre não grava nada, em vez de gravar em claro.
- `Secret` não aparece em `{:?}` e zera a memória ao sair.

### Quem decide é o navegador

O processo da página só diz que tipo de campo está em foco e onde ele está. O
navegador desenha o menu e, depois da escolha, manda **só o par escolhido**. A
lista de contas nunca entra na página.

- **Origem:** sai da trava do `host.rs`, nunca da mensagem. A conta só aparece na
  mesma origem (esquema, host e porta). Uma senha de `https` não aparece em `http`,
  e `login.site.com` não é `site.com`.
- **Documento:** a mensagem leva o número da navegação. A de um documento que já
  saiu é descartada dos dois lados, e a origem é conferida de novo no clique.
- **Sem preencher no carregamento.** O menu só aceita escolha 400 ms depois de
  aparecer, para um clique já em andamento não cair nele.
- **Só campos visíveis.** Escondido, minúsculo, transparente, fora da página ou
  cortado não recebe nada, e o menu diz o que será preenchido.
- **Quadros:** um `iframe` não participa. O aviso vale só para o documento
  principal, e o navegador descarta o que vier do processo de um quadro.
- **Tetos** em todo texto e lista do protocolo; o que passa deles encerra o
  processo da página.
- Um valor preenchido dispara `input` e `change`.

### Salvar

Depois de um envio (formulário, `fetch`/XHR ou mudança de rota com senha digitada), o
navegador espera a página assentar. Se o campo de senha sumiu, pergunta. Se ele
continua lá, o login falhou e nada é oferecido. O cartão é do navegador e a senha
fica só na memória até a resposta.

### `about:passwords`

Tem métodos próprios, que nenhuma outra página alcança, nem as internas. A lista vai
sem senhas. Ver, copiar e exportar pedem o Windows Hello (`UserConsentVerifier`) ou, sem
ele, a credencial do Windows. A confirmação vale 60 s e só para a aba que pediu; exportar
  pergunta sempre.
A senha copiada vai marcada para ficar fora do histórico e da nuvem da área de
transferência, e sai de lá em 45 s ou ao fechar o Rush, se ainda for ela.

### Importação

- Só depois do clique, e só do navegador e do perfil escolhidos. O histórico é
  copiado para uma pasta temporária; nada é escrito no perfil do outro.
- São lidos apenas `Bookmarks`, `History` e `places.sqlite`. **Senhas de outros
  navegadores só entram pelo CSV que a pessoa exportou.** O Rush não abre
  `Login Data`, `Local State`, `key4.db`, `logins.json` nem `Cookies`.
- Desfazer guarda ids e resumos de 64 bits, sem endereços.

**Leitor de SQLite próprio, e não o `winsqlite3.dll`.** O arquivo vem de fora e pode ter
sido adulterado.

| | próprio | `winsqlite3.dll` |
|---|---|---|
| Quem lê o dado | Rust sem `unsafe`, com tetos | C, dentro do processo do navegador |
| Superfície | percorrer tabelas | o SQL inteiro, gatilhos e visões do arquivo |
| Custo | cerca de 450 linhas | FFI e as versões de cada Windows |
| Cobertura | tabelas comuns, WAL, UTF-8/16 | tudo |

O que o próprio não lê (tabelas `WITHOUT ROWID`, transação pela metade no diário) não
aparece nesses históricos, ou vira o pedido de fechar o outro navegador.

## Modelo de ameaça

| Ataque | Protege? |
|---|---|
| Alguém copia a pasta do perfil, ou o disco sem a sessão do Windows | sim: falta a chave da DPAPI |
| Outro usuário do mesmo computador | sim |
| Arquivo adulterado ou truncado | é detectado; nada é aceito pela metade |
| Página comprometida pede contas de outro site | sim: a origem é da trava |
| Página comprometida no próprio site | recebe só a conta escolhida ali |
| Site com campos escondidos | não recebem nada |
| Pessoa que senta na máquina destravada | ver, copiar e exportar pedem o Windows; **preencher, não** |
| Programa malicioso com o mesmo usuário do Windows | **não**: ele pode chamar a DPAPI, ler a memória ou o teclado |
| Administrador do computador | **não** |
| CSV exportado | **não**: é texto claro, e a página avisa antes |

## Consequências

- Reinstalar o Windows ou redefinir a senha da conta por fora perde o cofre. Quem
  quer cópia exporta o CSV.
- Cartões ficam de fora: pedem confirmação a cada uso e regras próprias.
- Sem JavaScript na página não há preenchimento.
- A janela privada lê o cofre do perfil quando a pessoa pede e não grava nada.
- A `feature` `ui-teste` troca o pedido do Windows, a área de transferência e os
  diálogos por outros de mentira, para conferir a janela por roteiro. Não vai na versão
  distribuída.
