<p align="center">
  <img src="assets/bigsound-speaker-big.png" alt="Ícone do BigSound: alto-falante com a marca Big" width="112" height="112" />
</p>

# BigSound

Processamento de áudio para todo o sistema no BigCommunity/BigLinux, com
PipeWire, seis módulos DSP em Rust, espacialização HRTF e interface
GTK4/libadwaita. O processamento roda dentro do dispositivo de saída em uso
(alto-falantes, fones, Bluetooth), sem criar outra saída: navegadores,
players, jogos e chamadas passam por ele, e a saída escolhida no menu de som
do sistema continua sendo a saída.

## Interface

A janela tem uma barra lateral com as páginas, cada uma com o seu estado
como subtítulo (**Processamento de áudio**: "Ligado · Automático";
**Programas**: quantos programas tocam e gravam, "2 tocando · 1 gravando"; **Saída** e **Entrada**: o
dispositivo em uso e o volume, "Notebook · 72%"; **Placas e perfis**:
quantas placas), e a página escolhida ao lado. As
duas colunas ficam sempre à vista; a largura mínima da janela é 770 px. O
menu principal (☰, ou F10) tem **Salvar como preset…**, **Importar
preset…**, **Exportar preset…** e **Sobre o BigSound**.

### Processamento de áudio

O cartão do topo diz o estado em uma palavra, **Ligado**, **Desligado** ou
**Sem processamento** (um módulo falhou e o som passa sem os ajustes; a
faixa no topo da página oferece **Recarregar**), com o dispositivo em uso e
o interruptor que liga e desliga o processamento; clicar na palavra também
o aciona. **Ajustado por você** aparece quando algum controle difere da
otimização, com **Restaurar** e **Salvar como preset…**. Num dispositivo
Bluetooth uma linha avisa que o volume máximo está limitado, e um
dispositivo Bluetooth que não se declara fone pergunta **Parece um fone?**,
com **Otimizar para fones de ouvido** e um botão para dispensar.

**Otimizado para** fica em **Automático** (a escolha para o tipo de
dispositivo reconhecido) ou em **Escolher**, que mostra os seis ladrilhos
(Alto-falantes do notebook, Fones de ouvido, Caixa Bluetooth, TV ou
monitor, Caixas de som, Neutro) e os **Meus presets**; cada preset tem um
menu ⋮ (ou o clique direito) com Renomear…, Exportar… e Excluir, que deixa
**Desfazer** no aviso. **Som com profundidade** escolhe Desligado, Suave,
Natural ou Intensa. Os **Ajustes rápidos** são Grave, Clareza e Volume
uniforme; cada barra marca o valor da otimização em uso, e o número ao lado
se digita. Com o processamento desligado, a otimização e a profundidade
ficam indisponíveis e os ajustes somem.

<p align="center">
  <a href="assets/screenshots/main-light.png"><img src="assets/screenshots/main-light.png" alt="Página Processamento de áudio do BigSound" width="760" /></a>
</p>

### Ajustes avançados

Os controles na ordem em que o som passa por eles: Reforço de grave
(frequência e filtrar o grave original), Clareza, Estéreo (largura e centro
do grave), a linha do Equalizador e Volume e proteção (ganho de entrada,
proteção contra estouro, teto de saída e recuperação). Cada barra marca o
valor da otimização em uso, e todo número se digita.

<p align="center">
  <a href="assets/screenshots/advanced-light.png"><img src="assets/screenshots/advanced-light.png" alt="Página Ajustes avançados" width="760" /></a>
</p>

### Equalizador

As seis faixas, de 100 Hz a 12 kHz, sobre a curva da soma delas, calculada
com os filtros do BigEq a 48 kHz; a legenda diz de quanto a quanto a curva
vai. **Plano** zera as faixas e **Restaurar** volta ao equalizador da
otimização. A linha Equalizador dos ajustes avançados diz "Da otimização",
"Plano" ou "Personalizado".

<p align="center">
  <a href="assets/screenshots/equalizer-light.png"><img src="assets/screenshots/equalizer-light.png" alt="Página Equalizador" width="760" /></a>
</p>

### Programas

**Tocando agora** tem uma faixa de mixer por programa que toca, na ordem
em que começaram, e **Sons do sistema** no fim; **Gravando**, uma por
programa que grava. Cada faixa tem o volume com o nível do som, o mudo, o %
digitável e **Canais**. A de um programa que toca tem também o botão de
saída, com o nome curto do dispositivo onde ele toca, e **Voz** (veja
[Destacar a voz](#destacar-a-voz)); a de quem grava, o botão de entrada, com
os microfones e "O que toca em …" de cada saída. O menu do botão começa por
"Sempre o dispositivo em uso", o padrão; um programa preso a outro
dispositivo fica com o botão tingido. Quando um player MPRIS combina com o
programa, a faixa mostra o título e o artista do que toca, "· Pausado" se
pausado, e o botão de tocar e pausar. **Sons do sistema** é o volume com que
começa todo som de aviso da área de trabalho.

<p align="center">
  <a href="assets/screenshots/programs-light.png"><img src="assets/screenshots/programs-light.png" alt="Página Programas: Jogo com Voz ligada, Rádio pausado, Sons do sistema, Destacar a voz e um programa gravando o que toca" width="760" /></a>
</p>

As imagens são capturas reais no tema claro, em português e resolução 2×,
numa sessão privada de teste. Nenhum dispositivo físico, áudio pessoal ou
desktop do usuário foi capturado. Clique nas imagens para ver os originais.

### Saída, Entrada e Placas e perfis

Fazem o que o pavucontrol faz, lendo o grafo do PipeWire direto (o crate
`bigsound-audio`), sem passar pelo daemon. Todo volume é a mesma faixa:
nome e detalhe do aparelho, "Em uso", as ferramentas, e embaixo o mudo, a
barra de 0 a 153 % com marca em 100 % e o nível do som dentro dela, e o
número, que se digita (a dica dá o dB). Acima de 100 % uma nota leva à
**Proteção contra estouro**.

- **Saída**: as saídas na ordem do sistema. O rádio ou o nome põe uma em uso
  sem tirá-la do lugar. **Canais** mostra um volume por canal do perfil
  atual, e numa saída cada canal tem **Testar**, um som de um segundo só
  naquele canal, que passa pelo processamento. **Mais ajustes** abre o
  conector, o atraso extra (−500 a 500 ms) e, no HDMI ou S/PDIF, os formatos
  que o aparelho decodifica. Um Bluetooth reconhecido como caixa pergunta
  "Parece um fone?".
- **Entrada**: as entradas, com os mesmos controles; **O som que toca, para
  gravação** tem uma faixa por saída, cujo volume e mudo valem só para quem
  grava aquela saída, e diz quem grava agora; **Abrir o app Microfone**
  quando ele está instalado.
- **Placas e perfis**: o perfil de cada placa, o codec do Bluetooth, o
  caminho para os formatos e o teste das caixas de uma TV, e duas
  configurações do WirePlumber para todos os dispositivos: **Todas as saídas
  em mono** (`node.features.audio.mono`) e **Ligar o microfone do Bluetooth
  sozinho** (`bluetooth.autoswitch-to-headset-profile`).

O nível só é medido para as faixas da página à vista, numa saída que toca
ou numa entrada que algum programa grava; com a janela escondida ou
minimizada, ou em outra página, nada é medido.

## Instalação

Requer Linux com PipeWire ≥ 1.6.10, WirePlumber ≥ 0.5.18, GTK ≥ 4.22,
libadwaita ≥ 1.9, libmysofa e FFTW (os dois vêm com o pipewire-audio),
gettext, Rust/Cargo e, para compilar, clang (as ligações do PipeWire são
geradas pelo bindgen).

### Arch / BigCommunity

No BigCommunity, instale pelo repositório (`sudo pacman -S bigsound`). Para
compilar a receita do pacote, que baixa a versão publicada em `big-comm/bigsound`:

```bash
cd pkgbuild
makepkg -si
systemctl --user restart wireplumber.service
systemctl --user start bigsound-daemon.service
```

A receita instala os plugins LADSPA, o script e a configuração do
WirePlumber que colocam a cadeia dentro dos dispositivos de saída, o daemon,
a interface, traduções e perfis. O WirePlumber lê o script ao iniciar e o
daemon sobe a cada login; os comandos acima só evitam sair da sessão logo
após instalar.

### Compilação e instalação local

```bash
./scripts/install.sh
```

O instalador compila com o lockfile e instala tudo no usuário, sem sudo:
plugins em `~/.local/lib/ladspa`, o script do WirePlumber em
`~/.local/share/wireplumber/scripts/bigsound/` e a configuração em
`~/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf`. O PipeWire só
carrega plugins de um grafo de dispositivo a partir do seu caminho LADSPA,
então o instalador acrescenta `~/.local/lib/ladspa` a ele em
`~/.config/environment.d/60-bigsound-ladspa.conf`. Ele inicia o daemon,
remove o motor de áudio de versões anteriores (o sink "BigSound") e mostra
como reiniciar o PipeWire e o WirePlumber, sem reiniciá-los.

## Uso

1. Use o som normalmente: com o processamento ligado (padrão), o dispositivo
   em uso toca com o BigSound.
2. Abra o aplicativo: **Processamento de áudio** mostra o dispositivo
   processado e para que ele está otimizado; **Escolher** troca a otimização.
3. Troque de alto-falante ou fone no **menu de som** do sistema, como sempre.
4. Use os **Ajustes rápidos**, os **Ajustes avançados** e o **Equalizador**
   para parâmetros específicos, e salve o resultado como preset.
5. Use **Programas** para o volume e o dispositivo de cada programa, e
   **Voz** para tirar o ruído de fundo das vozes de um programa ou aba.
6. Use **Saída**, **Entrada** e **Placas e perfis** para o dispositivo em
   uso, volumes por canal, conector, atraso, formatos, perfis e codecs.

### Trocar de alto-falante ou fone

O BigSound processa a saída padrão do sistema, a escolhida no menu de som:
trocar de dispositivo ali troca o dispositivo processado, e conectar ou
desconectar um dispositivo segue a política do sistema (WirePlumber). Cada
troca aplica o perfil do tipo de dispositivo (Laptop Speaker, Headphones,
Bluetooth, HDMI / TV ou o perfil BigSound), ou o que você escolheu para
aquele dispositivo (veja [Perfis](#perfis)). Os demais dispositivos também
carregam a cadeia, cada um com o seu perfil, para o caso de um aplicativo
tocar direto neles. Saídas virtuais (filtros, loopbacks, rede) não são
processadas; se uma delas for a saída padrão, a interface diz isso.

Num dispositivo Bluetooth o limitador fica sempre ligado, com teto de no
máximo −1,5 dB: os codecs (SBC, aptX, AAC) distorcem um sinal mais alto. Se o
perfil pede mais (Headphones usa 0 dB; Studio Reference desliga o
limitador), a interface e `bigsound status` mostram o teto mantido.

Para ouvir **sem** processamento, desligue o interruptor do cartão do topo no
aplicativo (ou `bigsound disable`): a cadeia sai de todos os dispositivos
na hora, com o som tocando. `bigsound enable` liga de novo.

**Restaurar** reaplica a otimização em uso inteira, incluindo os controles
avançados, e mantém o modo (Automático ou a sua escolha); ele aparece quando
os ajustes diferem dela. `Ctrl+1` abre **Processamento de áudio**, `Ctrl+2`
**Programas**, `Ctrl+3` **Saída**, `Ctrl+4` **Entrada** e `Ctrl+5` **Placas e
perfis**; `Esc` ou `Alt+←` volta de uma subpágina. A janela abre na hora e acompanha o
daemon pelo sinal D-Bus `StateChanged`, sem consultas periódicas: mudanças
de perfil pelo daemon/CLI e alterações de dispositivos aparecem assim que
acontecem. Nenhuma chamada D-Bus espera na thread GTK; escritas são
serializadas e movimentos consecutivos dos sliders são agrupados. Falhas
são exibidas e os controles voltam ao estado confirmado pelo daemon.

Se o daemon não responde, a janela mostra **serviço do BigSound
indisponível** no lugar dos controles, com o comando que o inicia; os
controles voltam sozinhos quando ele responde.

### Perfis

Há 6 perfis, um por tipo de dispositivo (o campo `base` do perfil):

| Otimizado para | `base` | Perfil |
|---|---|---|
| Alto-falantes do notebook | `notebook` | Laptop Speaker |
| Fones de ouvido | `fones` | Headphones |
| Caixa Bluetooth | `bluetooth` | Bluetooth |
| TV ou monitor | `tv` | HDMI / TV |
| Caixas de som (e o que nenhum outro reconhece) | `caixas` | BigSound |
| Neutro | `neutro` | Studio Reference |

Esses nomes são os identificadores usados na CLI; a interface os traduz.
Em **Automático**, o padrão, cada dispositivo toca o perfil do seu tipo.
Aplicar um perfil (`bigsound profile apply`) é uma escolha sua para aquele
dispositivo, lembrada até `bigsound profile auto` voltar ao Automático.
Uma saída Bluetooth que não se declara fone é tomada por caixa; se for um
fone, `bigsound device headphone <saída>` faz o Automático escolher
Headphones para ela, e `bigsound status` lembra disso enquanto ninguém
responde.

A **profundidade** (`depth`) tem quatro valores: 0 desligada, 1 Suave
(crossfeed), 2 Natural e 3 Intensa (os dois modos de HRTF). Os perfis de
dispositivo começam em Intensa; Studio Reference, desligada.

O **modelo de cabeça** da HRTF é o Neumann KU100 (SADIE II D1, o padrão) ou
o KEMAR (SADIE II D2), em Ajustes avançados ou com
`bigsound head-model KEMAR`. Trocar carrega de novo o grafo do dispositivo,
porque o arquivo do convolver é configuração e não controle, então o som
pausa por um instante. O modelo faz parte do perfil: um preset o guarda pelo
nome, e um perfil salvo antes disso toca o KU100.

Também dá para usar as medições da **própria cabeça** (ou de outra) num
arquivo SOFA (AES69, `SimpleFreeFieldHRIR`, até 64 MiB): "Carregar arquivo
SOFA…" na mesma lista. O daemon lê o arquivo com a libmysofa, num processo
à parte com limite de memória e de tempo, pega as medições a ±30° e ±47° no
plano horizontal (interpolando quando o arquivo não tem esses ângulos e
reamostrando para 48 kHz), monta os conjuntos Natural e Intensa como o
`scripts/make-hrir.py` monta os do KU100 e do KEMAR, com a FFTW, e guarda
tudo em `~/.local/share/bigsound/hrtf/<sha256>/`. Leva cerca de um segundo
e o modelo passa a tocar na hora, como "Arquivo próprio: <nome>". Um
arquivo que não serve (danificado, cortado, sem as duas orelhas) é recusado
com o motivo no log do daemon e um aviso na linha. O perfil guarda o modelo
como `"hrtf": {"sofa": {"name", "sha256"}}`; um preset exportado leva o
próprio arquivo em `data` (base64), e importar em outro computador grava o
SOFA e monta os conjuntos de novo.

Os ajustes do momento se guardam como **preset** com qualquer nome de até 64
caracteres; o preset lembra o tipo de dispositivo em uso como `base`. O
arquivo de um preset é `~/.config/bigsound/profiles/99-user-<nome>.json`,
com o nome em minúsculas, só letras e números ligados por `-`; o nome
exibido fica dentro do JSON. Importar um preset com um nome que já existe
acrescenta " (2)".

```bash
bigsound status
bigsound enable
bigsound disable
bigsound show
bigsound profile list
bigsound profile apply Headphones
bigsound profile auto
bigsound set depth 1
bigsound set bigclarity:mix 0.2
bigsound set bigeq:1k 3
bigsound profile save "Filmes no sofá"
bigsound profile rename "Filmes no sofá" "Filmes"
bigsound profile import Filmes.bigsound.json
bigsound device headphone bluez_output.00_1B_66_A1_B2_C3.1
bigsound doctor
```

`bigsound doctor` confere, sem mudar nada, se os scripts e a configuração do
WirePlumber estão instalados e não são encobertos por cópias em
`~/.config` ou `~/.local/share`, se os plugins carregam do caminho que o
grafo usa e estão no caminho LADSPA do PipeWire e do WirePlumber, se o grafo
do dispositivo em uso rodou com os controles do perfil e se algum módulo
falhou. Termina com código 1 quando encontra um problema.

`bigsound status` mostra se o processamento está ligado, o dispositivo
processado e se o grafo dele já rodou (`graph: live`; um grafo só informa
seus controles depois de tocar algo). Se um módulo falha (um erro interno
capturado no plugin), ele deixa o áudio passar sem processamento até o grafo
recarregar; `bigsound status` e a interface avisam, e desligar e ligar o
processamento recarrega o grafo.

Perfis personalizados ficam em `~/.config/bigsound/profiles/`, ou no diretório
correspondente a `XDG_CONFIG_HOME`. Reabra a interface para incluir um perfil
criado externamente na lista.

Um perfil com `match_patterns` é aplicado sozinho aos dispositivos cujo texto
`<form-factor>@<sink>::<porta>` (ou `<sink>::<porta>`, sem form factor) uma
das expressões reconhece. Se mais de um perfil reconhece o dispositivo, vence
o de maior `priority`; nomes desempatam em ordem alfabética. Os perfis de
dispositivo incluídos usam prioridades negativas (Headphones −10, Bluetooth
−20, HDMI / TV −30, Laptop Speaker −40), então um perfil seu sem `priority`
vence onde os dois reconhecem o dispositivo.

Ajustes feitos num perfil ficam com o dispositivo em que foram feitos: ao
voltar a ouvir nele (outra saída, reinício do daemon ou da sessão), o
BigSound reaplica o perfil, escolhido ou automático, com os controles
alterados. Se você escolheu um perfil que deixou de existir, ou o Automático
passa a escolher outro, o dispositivo toca o perfil do Automático sem os
ajustes. São
lembrados os 16 dispositivos ajustados mais recentemente, em
`~/.config/bigsound/device-controls.json`; só as diferenças em relação ao
perfil são guardadas, então os demais controles acompanham atualizações do
perfil. A interface e `bigsound status` indicam quando o perfil está
ajustado. **Restaurar** reaplica o perfil sem os ajustes. Para
reutilizar um ajuste em outros dispositivos, salve-o como preset.

### Destacar a voz

**Voz**, na faixa de um programa em **Programas**, tira o ruído de fundo das
vozes só naquele programa ou aba do navegador: uma aula no navegador, uma
chamada, um podcast. O restante do som toca como está. O filtro é o do
aplicativo de microfone do BigLinux (pacote
`biglinux-noise-reduction-pipewire`); sem ele, ou com uma versão anterior ao
filtro de saída, uma faixa no topo da página diz o que falta, com
**Instalar** quando há uma loja de aplicativos, e os botões **Voz** ficam
indisponíveis.

Ligada, **Voz** fica preenchida na cor de destaque e vale para aquele som
enquanto ele toca: as outras abas do mesmo navegador continuam como estão.
A marca embaixo da faixa ("Sempre no Spotify", "Em todas as abas do
Chromium") lembra o programa: todos os sons dele passam pelo filtro, agora e
sempre que ele tocar, inclusive depois de reiniciar; desmarcar esquece. Os
programas lembrados ficam em `~/.config/bigsound/voice-programs.json`.
Desligar **Voz** mostra um aviso com **Desfazer**. Com **Voz** ligada, o
programa toca pelo filtro no dispositivo em uso, e o botão de saída fica
indisponível até ela ser desligada.

Enquanto algum programa usa o filtro, o grupo **Destacar a voz** mostra os
ajustes dele, que valem para todos: **Qualidade** (Econômica, DFN3, ou
Máxima, DPDFNet), **Mono** e **Intensidade**. O filtro só roda enquanto há
um som escolhido ou um programa lembrado tocando, e desliga 5 segundos
depois, então trocar de faixa não o reinicia. Ao ligar, ele leva cerca de
um segundo para começar, e o som escolhido toca sem limpeza até lá. Se o
filtro para (falha ou atualização do aplicativo de microfone), o som volta
ao dispositivo de saída, sem limpeza, até ele voltar. Os ajustes são
guardados pelo aplicativo de microfone, separados dos ajustes do microfone.
A voz do microfone é ajustada no próprio aplicativo de microfone.

```bash
bigsound voice status                # filtro, o que está tocando e programas lembrados
bigsound voice on 812                # limpa a aba ou programa número 812
bigsound voice off 812
bigsound voice remember firefox      # limpa todo o som do Firefox daqui em diante
bigsound voice forget firefox
bigsound voice set intensity 60      # também model dfn3|dpdfnet e channels stereo|mono
```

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
| HRTF | Par de caixas ouvido pelos fones, com as respostas do SADIE II (KU100 ou KEMAR) ou de um arquivo SOFA próprio: natural (±30°, centro neutro) ou intensa (±47°, voicing de referência para fones) |
| BigEq | Equalizador RBJ: shelf de graves em 100 Hz, picos em 300 Hz, 1 kHz, 3 kHz e 6 kHz e shelf de agudos em 12 kHz, ±12 dB |
| BigLoud | Compressor estéreo vinculado, volume do sistema e limiter com lookahead de 1,5 ms e detecção de true peak 4×; o ganho de compensação some abaixo de −40 dBFS RMS, então silêncio e chiado não sobem com ele. Com o limiter desligado (perfil Studio Reference), o áudio só é atrasado e passa de 0 dBFS quando a fonte passa |

A cadeia roda dentro do conversor de cada dispositivo de saída ALSA ou
Bluetooth, como um grafo de filtros do PipeWire. O script
`bigsound/processing.lua` do WirePlumber carrega o grafo descrito em
`/usr/share/wireplumber/wireplumber.conf.d/80-bigsound.conf` enquanto existe
o nó `bigsound-processing`, que o daemon cria ao ligar o processamento e
remove ao desligar. O daemon gerencia parâmetros e perfis via D-Bus e os
envia a cada grafo; não processa as amostras.

O cancelamento de eco do aplicativo de microfone usa como referência o que
o alto-falante toca, lido do monitor do dispositivo, que fica antes do grafo
do BigSound. Com os módulos não lineares (grave sintético, exciter,
compressor), essa referência não bate com o som que sai, e parte do eco
volta para a chamada. Por isso o mesmo grafo, com os mesmos controles ao
vivo do dispositivo que ela escuta, roda também no fluxo de referência do
cancelador (`echo-cancel-sink`) enquanto o processamento está ligado. Sem
cancelamento de eco esse fluxo não existe e nada muda. Cada módulo BigX é um
plugin LADSPA independente; a HRTF usa o convolver e o mixer embutidos do
PipeWire. O processamento DSP validado não aloca memória
durante processamento, atualização de parâmetros ou reset.

Compare efeitos em volume moderado e com loudness equivalente. O limiter
olha 1,5 ms adiante e detecta picos entre amostras com sobreamostragem 4×
(BS.1770-4): a saída fica no teto com tolerância de 0,1 dB, e o limiter
acrescenta cerca de 1,6 ms de latência (77 amostras a 48 kHz). O volume
do sistema continua sendo aplicado pelo próprio dispositivo, no mixer de
hardware quando ele existe, uma única vez. A liberação do limitador (5–200 ms) é o tempo que o volume leva para
voltar depois de um pico: mais curta, a música soa mais densa e alta, com os
instrumentos baixos mais à frente; mais longa, soa mais limpa. Os perfis usam
10 ms; um limiter que trabalha sobre grave forte pede uns 25 ms para não
distorcer o grave. Os
harmônicos de BigBass e BigClarity vêm de polinômios de Chebyshev sobre a
banda normalizada, sem intermodulação; o BigClarity limita a banda a um
quarto da taxa de amostragem, então o 2º harmônico não sofre aliasing.
Os controles dos módulos BigX mudam em rampas de 20 ms, sem cliques; a
liberação muda só a velocidade da recuperação, a partir do ganho atual. O
mixer embutido do PipeWire troca os ganhos de uma vez, então o daemon passa
de um modo de espacialização a outro em 16 passos (cerca de 0,4 s).
Largura acima de 1,5 pode alterar a fase de material panoramizado. O atraso
do crossfeed (0–300 µs) soma-se ao atraso do próprio filtro de sombra da
cabeça; crossfeed não é decodificação surround e é a profundidade Suave
(quantidade 0,4, corte em 720 Hz, 69 µs).

A espacialização simula duas caixas à frente com as respostas medidas numa
cabeça artificial do banco SADIE II, a Neumann KU100 ou a KEMAR (Universidade
de York, Apache-2.0; veja `data/hrir/NOTICE`). O modo natural usa caixas a ±30° com
o centro equalizado para soar neutro. O modo intenso usa caixas a ±47° e
equaliza o centro (L=R) e o lateral (L−R) para o voicing de referência para
fones: grave mono e encorpado, médios recuados em 700 Hz–1 kHz, presença e
brilho realçados. O perfil Headphones usa o modo intenso com o equalizador
na curva de referência e desliga grave sintético, exciter, crossfeed e
compressão; o limiter continua como proteção, com teto de 0 dBTP e
liberação de 10 ms. Os demais perfis de dispositivo também usam o modo
intenso, com o equalizador plano; Studio Reference deixa a espacialização
desligada.
Processamento de Bluetooth não recupera informação descartada pelo codec.

Perfis salvos antes desta versão guardavam o atraso total do crossfeed; ao
carregá-los, o BigSound subtrai o atraso do filtro (280 µs com corte em
700 Hz viram 53 µs). Perfis salvos antes da espacialização carregam com ela
desligada e o equalizador plano. Perfis salvos e ajustes por dispositivo
anteriores ao controle de liberação do limitador carregam com 50 ms, a
liberação que tocavam. Presets salvos antes do campo `base` carregam com
`caixas`, e ajustes por dispositivo anteriores ao Automático contam como
escolha sua quando o perfil difere do que o Automático escolhe.

## Desenvolvimento e validação

```bash
cargo build --release --locked
./scripts/validate.sh
BIGSOUND_TEST_SESSION=1 ./scripts/validate.sh
gui-run --scale 2 --size 2400x1600 -- python3 scripts/test-gui.py --target target/release --theme light
gui-run --scale 2 --size 2400x1600 -- python3 scripts/test-gui.py --target target/release --theme dark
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
