<p align="center"><img src="crates/sincro-app/assets/eclipse.png" width="80" alt=""></p>
<h1 align="center">Sincro</h1>
<p align="center">Compartilhe uma tela ou janela com seus amigos pela internet ou pelo Radmin VPN.<br>Mostre o jogo e deixe o áudio da chamada fora da transmissão.</p>
<p align="center"><strong>Windows 11 x64 · 2 a 5 pessoas · até 1080p a 60 FPS</strong></p>
<p align="center">
  <a href="https://github.com/GabrielMeurer001/Sincro/releases/latest/download/sincro.exe"><strong>Baixar sincro.exe</strong></a> ·
  <a href="https://github.com/GabrielMeurer001/Sincro/releases/latest">ZIP e notas da versão</a> ·
  <a href="#primeira-sala">Primeira sala</a> ·
  <a href="#som-da-transmissão">Som</a> ·
  <a href="#atualizações">Atualizações</a>
</p>

![Sala Jogos com a lista de amigos, a sala ativa em verde e o botão Compartilhar tela no canto inferior direito](media/sala.png)

## Conexão na 0.4.2

Ao criar um grupo, escolha como os amigos vão se conectar. Para alterar a escolha em um grupo salvo, abra **Configurações → Rede**, escolha o modo e clique em **Salvar**. Isso encerra a transmissão atual. O dono pode enviar um novo convite para todos adotarem o mesmo modo. O grupo, os membros e as salas são preservados.

| Modo | O que cada amigo precisa |
| --- | --- |
| Internet (Iroh) | Sincro 0.4.0 ou posterior e uma interface IPv4 com rota de internet. Basta confirmar o convite. |
| Radmin VPN | Estar na mesma rede VPN. Os grupos e convites da série 0.3 continuam neste modo por padrão. |

No modo Internet, o Sincro usa um [retransmissor público da n0](https://docs.rs/iroh/latest/iroh/) para encontrar o outro PC e tenta uma rota direta. A sessão pode continuar pelo retransmissor com criptografia de ponta a ponta. Esse serviço pode observar dados de conexão, como IP, identificador de rede e volume de tráfego. O encontro inicial depende da disponibilidade desse retransmissor. Capacidade e latência variam por rota. O modo VPN não usa esse serviço.

Atualize os dois computadores para a **0.4.2**. Quem transmite precisa dessa versão para usar a qualidade adaptativa. Na rota direta e no Radmin, vale o perfil escolhido. Pelo retransmissor, o Sincro prioriza a nitidez de texto, respeita a resolução escolhida e reduz a taxa de quadros. O indicador de quem assiste mostra a rota e a resolução recebida.

| Tempo de ida e volta pelo retransmissor | Limites de vídeo | Taxa de bits alvo |
| --- | --- | --- |
| Até 850 ms | 1080p a 15 FPS | 600 kbit/s |
| De 851 a 1700 ms | 720p a 10 FPS | 320 kbit/s |
| Acima de 1700 ms | 480p a 8 FPS | 180 kbit/s |

Esses limites são escolhas do Sincro. A capacidade do retransmissor varia e cenas de muito movimento podem perder detalhes. O vídeo é codificado uma vez para o grupo e acompanha o espectador com maior atraso pelo retransmissor. Depois que a latência melhora, o aplicativo espera cerca de nove segundos antes de aumentar a qualidade. Quando todos os espectadores passam para a rota direta, o perfil escolhido volta sem essa espera.

### Quando alguém aparece offline ou o vídeo não abre

Abra **Ver diagnóstico** no pedido de entrada ou **Configurações → Diagnóstico**. Confira a última etapa da conexão, a rota de cada amigo conectado e a latência, quando disponível. O Windows pode mostrar uma regra de firewall aplicável mesmo que outra restrição impeça a conexão. O Sincro apenas consulta as regras.

Se a primeira imagem não chegar, o Sincro pede outro quadro completo. Após 15 segundos, ele libera o botão de assistir novamente. O relatório mostra o anúncio da transmissão, o pedido para assistir, a confirmação, a chegada de vídeo e a primeira imagem decodificada quando essas etapas ocorrem.

Em **Ver relatório**, revise o resumo das últimas oito tentativas em até 15 minutos. Use **Copiar** para colar numa conversa privada ou **Salvar na pasta de registros** para gerar um JSON. Os relatórios não são enviados automaticamente. O código temporário de um convite de internet ajuda a comparar os dois lados quando o pedido chega ao dono. Guarde os arquivos de identidade e os logs completos no seu PC.

## Convites e grupos

Dentro do grupo, abra **Convidar amigos** e escolha **Copiar link** ou **Copiar código**. Os dois funcionam em **Entrar com convite**. O Sincro mostra quando o dono recebe o pedido. Quem já tem aprovação pode usar um convite atualizado para reconectar sem repetir a aprovação.

**Copiar link** gera um endereço HTTPS para enviar em conversa privada. A página de convite no GitHub Pages oferece **Abrir no Sincro** e **Copiar código**. O código fica no fragmento depois de `#`. A página o lê localmente e o navegador não envia esse trecho ao servidor da página. Quem recebe o link completo pode ler os dados do convite, inclusive o endereço da VPN para grupos nesse modo. Compartilhe só com as pessoas que deseja convidar.

Para usar **Abrir no Sincro**, ative **Configurações → Perfil → Ativar links no Windows** no PC que vai receber o convite. Isso associa `sincro://` ao executável atual na sua conta. Se mover o programa, ative de novo. O link abre a confirmação de entrada. Você também pode colar o link na versão 0.4.1 ou usar o código sem abrir o navegador. Convites antigos continuam funcionando.

Em **Seus grupos**, a lixeira permite [apagar uma cópia ou encerrar um grupo](#apagar-um-grupo).

## Reconexão na 0.3.3

Cada PC guarda o endereço dos amigos aprovados para reencontrá-los ao reabrir o grupo. Em **Seus grupos**, confira a quantidade de membros para distinguir grupos com o mesmo nome.

Se vocês já estavam aprovados e aparecem offline, atualizem os dois PCs e entrem na mesma rede do Radmin. O dono abre o grupo que inclui os dois e envia um novo link. O amigo volta à tela inicial e usa **Entrar com convite**. Depois da reconexão, basta abrir o grupo salvo.

## Correção da 0.3.2

Os botões de minimizar, maximizar, restaurar e fechar agora ficam destacados assim que o cursor passa sobre eles, tanto na janela normal quanto na maximizada.

## Novidades da 0.3.1

![Cabeçalho com a sala Jogos, o indicador Transmitindo em 1080p a 60 FPS e os controles da janela](media/cabecalho.png)

Os controles da janela agora ficam na mesma linha que a sala e o estado da VPN. Arraste o cabeçalho para mover a janela ou clique duas vezes para maximizar e restaurar.

## Novidades da 0.3.0

- **Vídeo** — O Sincro escolhe os quadros pelo horário de captura. Isso evita que o intervalo mínimo de 16 ms limite o perfil de 60 FPS a 48 FPS em uma fonte regular de 144 Hz. O contador mostra o que foi codificado. Uma tela parada pode gerar menos quadros.
- **Áudio** — Entre PCs atualizados, o som estéreo usa Opus a 128 kbit/s. Para quem ainda usa a versão anterior, a transmissão mantém o PCM de 1.536 kbit/s. Os valores excluem os cabeçalhos de rede.
- **Atualizações** — A partir desta instalação, o aplicativo exige assinatura Ed25519 para atualizar o executável.

## Navegação

Ao compartilhar, **Transmitindo** aparece mesmo com a prévia desligada. Quando há espaço, o cabeçalho indica a resolução do vídeo codificado e a meta de FPS atual. A faixa abaixo mostra os FPS medidos. Ao assistir, o cabeçalho identifica quem transmite. A tela cheia oculta o cabeçalho e **Esc** o traz de volta.

Os bichinhos agora identificam grupos e amigos. Na barra à esquerda, a casa leva aos grupos salvos, o ícone de pessoas abre os convites e o último botão abre as configurações. A sala selecionada aparece em verde-menta. Para transmitir, procure o botão pêssego **Compartilhar tela**.

## Instalação no Windows

1. Baixe o [executável portátil](https://github.com/GabrielMeurer001/Sincro/releases/latest/download/sincro.exe) e guarde-o em uma pasta onde sua conta possa gravar. Se preferir o ZIP com guia e licenças, extraia os arquivos antes de abrir.
2. Apenas para o modo VPN, instale o [Radmin VPN](https://www.radmin-vpn.com/) em cada PC e conecte todos à mesma rede. Compartilhe a senha da rede em particular.
3. Abra **sincro.exe** com dois cliques. O programa já vem compilado com o runtime do Visual C++ incorporado. No Windows 11 N, instale também o [Media Feature Pack da Microsoft](https://support.microsoft.com/pt-br/windows/experience/platform-variants/media-feature-pack-for-windows-n).

Cada usuário tem uma identidade própria em `%LOCALAPPDATA%\Sincro`. Distribua só o executável ou o ZIP. Guarde os arquivos de identidade e configuração no PC de origem.

## Primeira sala

| Quem | Como entrar |
| --- | --- |
| Quem cria o grupo | Clique em **Criar um grupo**, informe o nome e seu apelido e escolha **Criar grupo e entrar**. Abra **Convidar amigos**, clique em **Copiar link** e compartilhe em particular. Mantenha esse grupo aberto. |
| Quem recebe o convite | Clique em **Entrar com convite**, cole o link ou o código, confira o grupo e a identificação do dono e clique em **Entrar no grupo**. |
| Quem criou o grupo | Confira cada pedido antes de clicar em **Aprovar**. |

<p align="center"><img src="media/entrada.png" width="760" alt="Criação do grupo com as salas Geral, Jogos e Desenvolvimento"></p>

Entrem na mesma sala. Quem vai transmitir escolhe **Compartilhar tela** e seleciona um monitor em **Telas** ou um programa em **Janelas**. Ajuste o cursor, a prévia e a qualidade. A captura só começa ao confirmar **Iniciar transmissão**.

Quem assiste pode escolher uma transmissão, entrar em tela cheia e ajustar o volume de 0 a 100% ou silenciar só a reprodução local. Use **Esc** para sair da tela cheia.

**Liderança da sala.** Clique com o botão direito no nome de um amigo para ver as ações disponíveis. O líder pode **Passar liderança** ou **Interromper transmissão**. Em salas fixas, o dono do grupo precisa estar conectado para confirmar a mudança de liderança. Em salas temporárias, passe a liderança antes de sair para manter a sala aberta.

## Trocar de grupo

Clique na **casa** na barra lateral. Isso encerra a transmissão ou a reprodução, sai da sala e guarda o grupo neste PC. Em **Seus grupos**, abra um grupo salvo. Em **Adicionar grupo**, crie outro ou use um convite.

![Início com os grupos Amigos e Faculdade à esquerda e as opções de criar e entrar à direita](media/grupos.png)

O Sincro mantém um grupo ativo por vez e reabre o último ao iniciar. Para começar na lista, volte ao início antes de fechar. Se precisar mudar de rede virtual no modo VPN, faça isso no Radmin VPN.

## Apagar um grupo

Clique na **casa** e depois na lixeira ao lado do grupo. Confira o nome, os membros e o identificador antes de confirmar.

- **Apagar deste PC** remove só a cópia local. Um membro pode voltar com um convite. Se você é o dono, apagar sua cópia também tira seu acesso à administração desse grupo.
- **Encerrar para todos** aparece apenas para o dono. Marque a opção e confirme para encerrar definitivamente. Mantenha o Sincro aberto no mesmo modo de conexão dos amigos. Cada membro recebe o aviso quando tenta se reconectar ao dono ou a outro PC que já recebeu a decisão. Até lá, uma cópia offline pode continuar visível e utilizável. Atualizem todos os PCs para a versão 0.3.4 ou posterior.

O Sincro guarda o aviso assinado e as chaves públicas dos contatos para propagar o encerramento e bloquear convites antigos. A rede do Radmin e os outros grupos são preservados.

## Som da transmissão

Imagem e áudio são independentes. Para mostrar todo o monitor enquanto conversa pelo Discord, selecione **Telas**, escolha **Tudo menos** e marque o Discord. Para transmitir apenas o som do jogo, escolha **Só um app** e selecione o jogo. O Sincro não captura o microfone.

![Escolha do monitor principal em 1080p a 30 FPS com o Discord excluído do áudio](media/som.png)

| Opção | O que os amigos ouvem |
| --- | --- |
| Sem som | Apenas vídeo. É o padrão de cada compartilhamento. |
| PC inteiro | A saída do computador, incluindo chamadas e notificações. O próprio Sincro fica de fora. |
| Tudo menos | O som do computador, com o aplicativo escolhido de fora. |
| Só um app | O aplicativo escolhido e seus processos filhos. |

Abra o aplicativo antes de escolher o filtro. Se ele não aparecer, clique na seta circular ao lado da lista. O filtro acompanha a árvore de processos do Windows. Ele não separa abas do navegador nem alcança processos independentes. Se houver várias instâncias principais com o mesmo nome, o áudio não inicia. Se o processo escolhido fechar, o envio de som para. Reinicie o compartilhamento para mudar a fonte.

Para evitar retorno, o Sincro silencia as outras transmissões enquanto você envia som.

## Configurações

| Aba | O que conferir |
| --- | --- |
| **Perfil** | Apelido, qualidade padrão, código de identificação, versão e atualizações. |
| **Rede** | Escolha Internet ou Radmin VPN por grupo. No modo VPN, o Sincro procura o adaptador do Radmin e tenta reencontrar membros aprovados. Escolha o adaptador se houver mais de um. Se a descoberta falhar, use **Conectar por IP** com o endereço do amigo no Radmin. |
| **Diagnóstico** | Consulte a saúde da conexão e exporte o relatório local. Confira os recursos H.264 disponíveis para enviar e receber vídeo. Se a transmissão travar, experimente 720p a 30 FPS. |

**Salvar** aplica as alterações. **Cancelar** desfaz as edições pendentes. A escolha do adaptador de rede entra em vigor imediatamente.

A prévia local mostra a imagem antes da compressão. A taxa de 60 FPS é uma meta que depende do computador e do conteúdo. A reprodução remota também depende da conexão.

## Atualizações

O Sincro consulta a última versão estável no GitHub ao abrir, sem exigir login. Para consultar manualmente, abra **Configurações → Perfil → Verificar atualizações**.

Encerre a transmissão e a reprodução, baixe a versão oferecida e aguarde a verificação do tamanho e do SHA-256. Clique em **Instalar e reiniciar**. A cópia anterior fica ao lado do programa em `sincro.exe.anterior`. O atualizador instalado a partir da versão 0.3.0 confere também a assinatura Ed25519 da versão e do SHA-256 com uma chave pública embutida. A primeira atualização de uma versão antiga para a 0.3.0 ainda usa a verificação anterior. A assinatura cobre o executável do atualizador automático, não o ZIP. O Windows ainda pode mostrar um aviso de editor desconhecido porque o executável não tem certificado Authenticode.

## Desenvolvimento

Aplicativo nativo em Rust com egui, Windows Graphics Capture, H.264 via Media Foundation, WASAPI e transporte QUIC autenticado entre os PCs. As capturas deste guia usam dados de demonstração.

No Windows 11 x64, com Rust estável MSVC, ferramentas de compilação C++ e Windows SDK, execute na raiz do projeto

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
.\packaging\build-portable.ps1
```

### Publicar uma versão

Altere `workspace.package.version` no Cargo.toml, execute `cargo check --workspace` para atualizar o Cargo.lock e repita as verificações e a compilação acima. Envie o commit para a branch principal e publique os arquivos de `dist` referentes a esse commit.

```powershell
$version = ((cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages | Where-Object name -eq "sincro-app").version
cargo run --locked -p sincro-app --example sign_release
if ($LASTEXITCODE) { throw "Falha ao assinar" }
cargo test --locked -p sincro-app --bin sincro local_signature -- --ignored
if ($LASTEXITCODE) { throw "Assinatura inválida" }
gh release create "v$version" .\dist\sincro.exe .\dist\sincro.exe.sig ".\dist\Sincro-$version-win64.zip" --target (git rev-parse HEAD) --title "Sincro $version" --generate-notes --latest
```

O atualizador exige os anexos **sincro.exe** e **sincro.exe.sig**. A chave privada do publicador está protegida pelo DPAPI da conta Windows que a criou, fora do repositório. Preserve o perfil e a chave em backup protegido. Perder o acesso à chave impede assinar para clientes já instalados. Rascunhos e pré-lançamentos ficam fora da verificação automática.

## Licenças

O código do Sincro está disponível sob a [licença MIT](LICENSE-MIT) ou a [licença Apache 2.0](LICENSE-APACHE), à sua escolha. As fontes [Baloo 2](crates/sincro-app/assets/fontes/OFL-Baloo2.txt) e [Nunito](crates/sincro-app/assets/fontes/OFL-Nunito.txt) usam a SIL Open Font License 1.1.

A implementação de Opus inclui os [avisos de licença de opus1 e libopus](packaging/Opus-LICENSE.txt).
