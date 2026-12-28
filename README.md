<p align="center"><img src="crates/sincro-app/assets/eclipse.png" width="88" alt=""></p>
<h1 align="center">Sincro</h1>
<p align="center">Compartilhe uma tela com seus amigos na mesma rede do Radmin VPN.</p>
<p align="center"><strong>Windows 11 x64 · 2 a 5 pessoas · até 1080p a 60 fps</strong></p>
<p align="center"><a href="https://github.com/GabrielMeurer001/Sincro/releases/latest"><strong>Baixar o Sincro para Windows</strong></a> · <a href="#som-da-transmissão">Configurar o som</a> · <a href="#atualizações">Atualizações</a></p>

![Entrada do Sincro em tema Eclipse](media/entrada.png)

## Instalação no Windows

O **sincro.exe** da release é portátil e já vem compilado para Windows 11 x64, com o runtime do Visual C++ vinculado estaticamente a partir da v0.1.1. Coloque o arquivo em uma pasta com permissão de escrita e abra com dois cliques. Se preferir o pacote com guia e licenças, extraia o ZIP **Sincro-…-win64.zip** antes de abrir. O arquivo *Source code* contém o código para desenvolvimento.

Cada usuário tem sua própria identidade e configurações em `%LOCALAPPDATA%\Sincro`. Para instalar em outro PC, distribua apenas o executável ou o pacote portátil. No Windows 11 N, instale o [Media Feature Pack da Microsoft](https://support.microsoft.com/pt-br/windows/experience/platform-variants/media-feature-pack-for-windows-n).

## Primeira sala

1. Conecte os computadores à mesma rede no [Radmin VPN](https://www.radmin-vpn.com/). Compartilhe a senha da rede separadamente e só com quem você conhece.
2. Baixe **sincro.exe** na versão mais recente e guarde em uma pasta onde você possa gravar arquivos. Todos devem usar a mesma versão.
3. Crie um grupo. Em **Convite e membros**, copie o convite e envie para seus amigos. Eles escolhem **Entrar com convite** e colam o código. Confira os pedidos antes de aprovar.
4. Entrem na mesma sala. Clique em **Compartilhar tela**, escolha uma tela ou janela e confirme em **Iniciar transmissão**. Entrar na sala por si só não inicia a captura.
5. Quem quiser assistir pode clicar na transmissão e ajustar o volume local de 0 a 100% ou silenciar.

O Sincro procura o adaptador ativo do Radmin e tenta reencontrar membros aprovados do grupo. Se a escolha do adaptador for ambígua, selecione-o em **Configurações**. Se a descoberta falhar, use **Conectar por IP VPN** com o endereço do amigo no Radmin.

![Sala Jogos com o painel de amigos](media/sala.png)

## Trocar de grupo

Clique em **‹ Início** ao lado do nome Sincro. Isso encerra a transmissão ou a reprodução, sai da sala e guarda o grupo neste computador. Em **Meus grupos**, selecione o grupo que deseja abrir. Também é possível criar outro ou usar um convite.

![Dois grupos salvos na tela inicial](media/grupos.png)

Só um grupo do Sincro fica ativo por vez. O aplicativo reabre o último grupo ativo quando você inicia o programa. Para começar direto na lista, volte ao início antes de fechar. A lista é independente das redes do Radmin VPN. Se os amigos usam outra rede, conecte-se a ela pelo Radmin.

Clique com o botão direito no nome de um amigo para ver as ações disponíveis. O líder pode **Passar liderança** ou **Interromper transmissão**. Em salas fixas, mantenha o dono do grupo conectado para confirmar uma mudança de liderança. Em salas temporárias, passe a liderança antes de sair para manter a sala aberta.

## Som da transmissão

A imagem e o áudio são independentes. Você pode mostrar o monitor inteiro e enviar só o som do jogo. O microfone fica fora da captura.

| Opção | O que os amigos ouvem |
| --- | --- |
| Sem som | Apenas vídeo. É o padrão a cada compartilhamento. |
| PC inteiro | A saída do computador, inclusive chamadas e notificações. O próprio Sincro fica de fora. |
| Tudo menos… | O som do PC com um aplicativo de fora. Se estiver em chamada, selecione o Discord. |
| Só um app | Apenas o aplicativo selecionado e seus processos filhos. |

![Configuração com dois monitores de exemplo e Discord excluído](media/som.png)

Abra o aplicativo antes de escolher o filtro. Use **Atualizar** se ele não aparecer. O filtro acompanha a árvore de processos do Windows. Ele não separa abas do navegador nem alcança um processo independente. Se houver várias instâncias principais com o mesmo nome, o áudio não inicia. Se o processo selecionado fechar, o envio de som para. Reinicie o compartilhamento para selecionar outra fonte.

Para evitar retorno, o Sincro silencia a reprodução das outras telas enquanto você envia som. Se o vídeo travar, experimente 720p a 30 fps. A barra de transmissão mostra a taxa de quadros codificados e a meta do perfil. A prévia local usa a imagem antes da compressão. A taxa de 60 fps depende do computador e do conteúdo. A reprodução remota também depende da rede.

## Atualizações

Ao abrir, o Sincro consulta a última versão estável no GitHub. Se houver uma versão mais nova, escolha baixar, aguarde a verificação do tamanho e do SHA-256 e confirme **Instalar e reiniciar**. Encerre a transmissão e a reprodução antes de instalar. A cópia anterior fica ao lado do programa em `sincro.exe.anterior`.

O repositório é público. O Sincro consulta o GitHub com o curl do Windows, sem exigir login. O executável desta versão não tem assinatura digital de editor.

## Desenvolvimento

Aplicativo nativo em Rust com egui, Windows Graphics Capture, H.264 via Media Foundation, WASAPI e transporte QUIC autenticado entre os PCs. As telas acima usam dados de demonstração. Os testes locais de rede e vídeo sintético não medem a experiência entre dois PCs.

No Windows 11 x64, com Rust estável MSVC, ferramentas de compilação C++ e Windows SDK, execute na raiz do projeto:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
.\packaging\build-portable.ps1
```

### Publicar uma versão

Altere `workspace.package.version` no Cargo.toml, rode `cargo check --workspace` para atualizar o Cargo.lock e repita os testes e a compilação acima. Envie o commit para a branch principal. Para publicar, por exemplo, a versão 0.1.2 a partir desse commit:

```powershell
gh release create v0.1.2 .\dist\sincro.exe .\dist\Sincro-0.1.2-win64.zip --target (git rev-parse HEAD) --title "Sincro 0.1.2" --generate-notes --latest
```

O anexo precisa se chamar **sincro.exe**. Rascunhos e pré-lançamentos ficam fora da verificação automática.

## Licença

Você pode usar o Sincro sob a [licença MIT](LICENSE-MIT) ou a [licença Apache 2.0](LICENSE-APACHE), à sua escolha.
