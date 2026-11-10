<p align="center">
  <img src="assets/bigsound-speaker-big.png" alt="Ícone do BigSound: alto-falante com a marca Big" width="112" height="112" />
</p>

# BigSound

Processamento de áudio para todo o sistema no BigCommunity/BigLinux, com
PipeWire, seis módulos DSP em Rust, espacialização HRTF e interface
GTK4/libadwaita. Funciona
com navegadores, players, jogos e chamadas quando **BigSound (DSP)** está
selecionado como saída do sistema.

## Interface

### Principal

Escolha um perfil, confirme a saída e ajuste grave, brilho, espaço estéreo e
compressão. O perfil **BigSound** é o ponto de partida equilibrado.

**Tema claro**

<p align="center">
  <a href="assets/screenshots/main-light.png"><img src="assets/screenshots/main-light.png" alt="Aba Principal do BigSound: perfil equilibrado, saída, resumo dos controles e quatro ajustes rápidos" width="760" /></a>
</p>

**Tema escuro**

<p align="center">
  <a href="assets/screenshots/main-dark.png"><img src="assets/screenshots/main-dark.png" alt="Principal do BigSound no tema escuro" width="760" /></a>
</p>

### Avançado

Os **24 controles** ficam organizados por módulo: síntese de grave, exciter
de agudos, imagem estéreo, crossfeed, espacialização para fones, equalizador
e dinâmica/saída. Frequências, drive, mix, atraso, as seis bandas do
equalizador e teto de pico ficam disponíveis sem ocupar a tela principal.

**Tema claro**

<p align="center">
  <a href="assets/screenshots/advanced-light.png"><img src="assets/screenshots/advanced-light.png" alt="Aba Avançado: parâmetros de grave e agudos; os demais módulos aparecem ao rolar a página" width="760" /></a>
</p>

**Tema escuro**

<p align="center">
  <a href="assets/screenshots/advanced-dark.png"><img src="assets/screenshots/advanced-dark.png" alt="Avançado do BigSound no tema escuro" width="760" /></a>
</p>

### Um resumo visual para cada perfil

As barras acompanham os **valores reais dos controles** de mix de grave,
brilho, largura estéreo, crossfeed, espacialização e compressão. A descrição e o símbolo do
perfil ajudam a identificar sua finalidade.

**Tema claro**

<p align="center">
  <a href="assets/screenshots/voice-light.png"><img src="assets/screenshots/voice-light.png" alt="Perfil Voz / Podcast com descrição e barras refletindo os valores dos controles" width="760" /></a>
</p>

**Tema escuro**

<p align="center">
  <a href="assets/screenshots/voice-dark.png"><img src="assets/screenshots/voice-dark.png" alt="Voz / Podcast do BigSound no tema escuro" width="760" /></a>
</p>

Esse resumo é um mapa dos ajustes, **não um analisador de espectro, medidor
de volume ou curva de resposta**. Percentuais indicam posições dos controles;
a largura estéreo aparece como fator: 1,0 é neutro. As barras são normalizadas
por suas faixas e não comparam grandezas físicas entre módulos.

As imagens são capturas reais nos temas claro e escuro, em português e resolução 2×,
numa sessão privada de teste. Nenhum dispositivo físico, áudio pessoal ou
desktop do usuário foi capturado. Clique nas imagens para ver os originais.

## Instalação

Requer Linux com PipeWire, GTK4, libadwaita ≥ 1.4, gettext e Rust/Cargo.

### Arch / BigCommunity

No BigCommunity, instale pelo repositório (`sudo pacman -S bigsound`). Para
compilar a receita do pacote, que baixa a versão publicada em `big-comm/bigsound`:

```bash
cd pkgbuild
makepkg -si
systemctl --user start bigsound-filter-chain.service bigsound-daemon.service
```

A receita instala plugins LADSPA, o motor de áudio, daemon, interface,
traduções, perfis e integração. O motor (`bigsound-filter-chain.service`)
sobe junto com o PipeWire e o daemon a cada login; o `systemctl` acima só
evita sair da sessão logo após instalar. Com os dois ativos, o BigSound
passa a ser a saída do sistema automaticamente.

### Compilação e instalação local

```bash
./scripts/install.sh
```

O instalador compila com o lockfile e tenta instalar os plugins no usuário;
a alternativa em `/usr/lib/ladspa` requer sudo. Ele instala e inicia o motor
de áudio e o daemon na sessão do usuário, e remove a configuração antiga em
`~/.config/pipewire/filter-chain.conf.d/10-bigsound.conf`, que criaria um
segundo sink "BigSound".

## Uso

1. Use o som normalmente: com **Processar o áudio do sistema** ligado (padrão),
   todo o áudio passa pelo BigSound.
2. Abra o aplicativo e escolha um perfil na aba **Principal**.
3. Deixe a saída física em **Automático** ou fixe seus alto-falantes/fones.
4. Use **Avançado** para parâmetros específicos.

### Trocar de alto-falante ou fone

Em **Automático**, a troca é automática, no laptop ou no desktop:

| O que você faz | O que o BigSound faz |
|---|---|
| Liga uma caixa ou fone **Bluetooth** | Passa a tocar nele e aplica o perfil Bluetooth |
| Desliga o Bluetooth | Volta para a saída anterior (alto-falante do laptop, P2, USB…) |
| Escolhe uma saída no **menu de som** do sistema | Toca nela, **continuando a processar** |
| Pluga um dispositivo USB ou liga um monitor HDMI | Nada muda sozinho: escolha-o no menu de som, se quiser |

Cada troca aplica o perfil do tipo de dispositivo (Laptop Speaker, Headphones,
Bluetooth, HDMI / TV ou o perfil BigSound). USB e HDMI não assumem sozinhos
porque microfones USB costumam ter saída de fone e monitores criam saídas ao
ligar. Se nenhuma saída lembrada estiver conectada, vale a prioridade do
PipeWire/WirePlumber. Uma saída **fixada** no aplicativo não muda com
conexões, só com uma escolha explícita no menu de som.

Para ouvir **sem** processamento, desligue **Processar o áudio do sistema** no
aplicativo (ou `bigsound disable`): o som vai direto para o dispositivo em
uso. Escolher **BigSound (DSP)** no menu de som, ou `bigsound enable`, liga
de novo.

O botão de restauração reaplica o **perfil selecionado inteiro**, incluindo
os controles avançados; ele fica ativo quando o perfil está ajustado.
`Ctrl+1` e `Ctrl+2` alternam as abas. A janela abre na hora e acompanha o
daemon pelo sinal D-Bus `StateChanged`, sem consultas periódicas: mudanças
de perfil pelo daemon/CLI e alterações de dispositivos aparecem assim que
acontecem. Nenhuma chamada D-Bus espera na thread GTK; escritas são
serializadas e movimentos consecutivos dos sliders são agrupados. Falhas
são exibidas e os controles voltam ao estado confirmado pelo daemon.

Enquanto o motor de áudio não está pronto, a janela mostra o motivo no
lugar dos controles: **iniciando**; **parado** ou **não instalado**, com a
explicação do systemd e o botão **Tentar novamente**, que inicia o motor;
**desativado** (mascarado), com o comando que o reativa; ou o **serviço do
BigSound indisponível**. Os controles voltam sozinhos quando o motor sobe.

| Objetivo | Perfil |
|---|---|
| Uso geral | BigSound |
| Escuta de referência | Studio Reference |
| Realce contido | Audiophile |
| Alto-falantes pequenos | Laptop Speaker |
| Fones | Headphones |
| Fones com caráter de cinema | Headphones - Cinema |
| Bluetooth | Bluetooth |
| TV / monitor externo | HDMI / TV |
| Cinema estéreo | Atmos / Cinema |
| Jogos | Gaming |
| Voz e diálogos | Voice / Podcast |
| Realce intenso | Punchy |
| Grave intenso | Bass Heavy |
| Escuta discreta | Late Night |
| Gravações ao vivo | Live / Concert |

Esses nomes são os identificadores usados na CLI; a interface os traduz.
Há 15 perfis. Cinco perfis de dispositivo e o fallback permitem seleção
automática conforme a saída. Um dispositivo fixado evita que outra saída
de maior prioridade altere o destino escolhido.

```bash
bigsound status
bigsound engine start
bigsound enable
bigsound disable
bigsound show
bigsound profile list
bigsound profile apply "Voice / Podcast"
bigsound set bigclarity:mix 0.2
bigsound set bighrtf:mode 1
bigsound set bigeq:1k 3
bigsound output list
bigsound output set <node.name>
bigsound output auto
bigsound profile save "Meu ajuste"
```

`bigsound status` mostra também o estado do motor de áudio: `running`,
`starting`, `failed` (com o motivo do systemd), `masked` ou `missing`.
Enquanto o motor não roda, o BigSound não assume a saída do sistema; o som
segue pela saída escolhida pelo WirePlumber. `bigsound engine start` inicia
o motor de novo depois de uma falha. Um motor mascarado só volta com
`systemctl --user unmask bigsound-filter-chain.service`.

Perfis personalizados ficam em `~/.config/bigsound/profiles/`, ou no diretório
correspondente a `XDG_CONFIG_HOME`. Reabra a interface para incluir um perfil
criado externamente na lista.

Ajustes feitos num perfil ficam com o dispositivo em que foram feitos: ao
voltar a ouvir nele (outra saída, reinício do daemon ou da sessão), o
BigSound reaplica o perfil escolhido com os controles alterados. São
lembrados os 16 dispositivos ajustados mais recentemente, em
`~/.config/bigsound/device-controls.json`; só as diferenças em relação ao
perfil são guardadas, então os demais controles acompanham atualizações do
perfil. A interface e `bigsound status` indicam quando o perfil está
ajustado. O botão de restauração reaplica o perfil sem os ajustes. Para
reutilizar um ajuste em outros dispositivos, salve-o como perfil.

## Cadeia de áudio

```mermaid
flowchart LR
    A[Aplicativos] --> B[BigBass]
    B --> C[BigClarity]
    C --> D[BigSpace]
    D --> E[BigCross]
    E --> H[HRTF]
    H --> I[BigEq]
    I --> F[BigLoud]
    F --> G[Saída física]
```

| Módulo | Processamento |
|---|---|
| BigBass | Síntese psicoacústica de grave: 2º, 3º e 4º harmônicos (polinômios de Chebyshev) que seguem o nível da banda |
| BigClarity | Exciter de agudos pelo 2º harmônico, com a banda limitada para não gerar aliasing |
| BigSpace | Largura estéreo Mid/Side acima de uma frequência de corte, com o grave preservado no centro |
| BigCross | Crossfeed de 1ª ordem para fones, com soma mono plana |
| HRTF | Par de caixas ouvido pelos fones, com as respostas do SADIE II (KU100): natural (±30°, centro neutro) ou intensa (±47°, voicing de referência para fones) |
| BigEq | Equalizador RBJ: shelf de graves em 100 Hz, picos em 300 Hz, 1 kHz, 3 kHz e 6 kHz e shelf de agudos em 12 kHz, ±12 dB |
| BigLoud | Compressor estéreo vinculado, volume do sistema e limiter com lookahead de 1,5 ms e detecção de true peak 4× |

O áudio passa pelo motor do BigSound: um processo próprio do PipeWire
(`bigsound-filter-chain.service`, configuração em
`/usr/share/pipewire/bigsound-filter-chain.conf`) que roda a cadeia com o
módulo filter-chain. O daemon gerencia parâmetros,
perfis e roteamento via D-Bus; não processa as amostras. Cada módulo BigX é um
plugin LADSPA independente; a HRTF usa o convolver e o mixer embutidos do
PipeWire. O processamento DSP validado não aloca memória
durante processamento, atualização de parâmetros ou reset.

Compare efeitos em volume moderado e com loudness equivalente. O limiter
olha 1,5 ms adiante e detecta picos entre amostras com sobreamostragem 4×
(BS.1770-4): a saída fica no teto com tolerância de 0,1 dB, e o limiter
acrescenta cerca de 1,6 ms de latência (77 amostras a 48 kHz). O volume
do sistema é aplicado dentro do BigLoud, antes do limiter, então aumentá-lo
não ultrapassa o teto. Os
harmônicos de BigBass e BigClarity vêm de polinômios de Chebyshev sobre a
banda normalizada, sem intermodulação; o BigClarity limita a banda a um
quarto da taxa de amostragem, então o 2º harmônico não sofre aliasing.
Os controles dos módulos BigX mudam em rampas de 20 ms, sem cliques. O
mixer embutido do PipeWire troca os ganhos de uma vez, então o daemon passa
de um modo de espacialização a outro em 16 passos (cerca de 0,4 s).
Largura acima de 1,5 pode alterar a fase de material panoramizado. O atraso
do crossfeed (0–300 µs) soma-se ao atraso do próprio filtro de sombra da
cabeça; crossfeed não é decodificação surround e só está ativo no perfil
Audiophile.

A espacialização simula duas caixas à frente com as respostas medidas na
cabeça artificial Neumann KU100 do banco SADIE II (Universidade de York,
Apache-2.0; veja `data/hrir/NOTICE`). O modo natural usa caixas a ±30° com
o centro equalizado para soar neutro. O modo intenso usa caixas a ±47° e
equaliza o centro (L=R) e o lateral (L−R) para o voicing de referência para
fones: grave mono e encorpado, médios recuados em 700 Hz–1 kHz, presença e
brilho realçados. O perfil Headphones usa o modo intenso com o equalizador
na curva de referência e desliga grave sintético, exciter, crossfeed e
compressão; o limiter continua como proteção, com teto de 0 dBTP. Headphones - Cinema também usa
o modo intenso; os demais perfis deixam a espacialização desligada e o
equalizador plano.
**Atmos / Cinema** é um preset estéreo, sem decodificação Dolby Atmos.
Processamento de Bluetooth não recupera informação descartada pelo codec.

Perfis salvos antes desta versão guardavam o atraso total do crossfeed; ao
carregá-los, o BigSound subtrai o atraso do filtro (280 µs com corte em
700 Hz viram 53 µs). Perfis salvos antes da espacialização carregam com ela
desligada e o equalizador plano.

## Desenvolvimento e validação

```bash
cargo build --release --locked
./scripts/validate.sh
BIGSOUND_TEST_SESSION=1 ./scripts/validate.sh
python3 scripts/test-gui.py --target target/release --theme light
python3 scripts/test-gui.py --target target/release --theme dark
python3 scripts/check-publication.py . --history
```

[VALIDATION.md](docs/VALIDATION.md) descreve verificações reproduzíveis.
[RELEASE-REVIEW.md](docs/RELEASE-REVIEW.md) registra evidências, limitações e
pendências de hardware/CI. Os testes privados usam D-Bus/PipeWire separados,
sem monitores de hardware ou conexão aos sockets de áudio do usuário.

Novas alterações são feitas em `dev-xathay` e revisadas por pull request para
`main`. Consulte [CONTRIBUTING.md](CONTRIBUTING.md).

O pacote do BigCommunity é gerado a partir de `pkgbuild/PKGBUILD`, no mesmo
formato dos demais pacotes do `big-comm`: o código vem de
`big-comm/bigsound` e a versão do pacote segue a data da compilação.

## Licença e autoria

GPL-3.0-or-later. Consulte [LICENSE](LICENSE).

Developed by BigCommunity Team.
Construído com Rust, PipeWire, GTK4, libadwaita e zbus.

O ícone combina um alto-falante estilizado, base grafite e acento ciano.
A assinatura Big foi reutilizada do ícone `big-audio-converter` do BigLinux;
a composição e a versão monocromática foram desenhadas para o BigSound.
Consulte [ICON-DESIGN.md](docs/ICON-DESIGN.md).
