# Arquitetura do BigSound

Como as partes do BigSound se encaixam: quem processa o som, quem guarda os
ajustes e como a janela fica em dia sem consultar o tempo todo. O mapa dos
crates está no [CONTRIBUTING.md](../CONTRIBUTING.md#mapa-dos-crates), e o
que cada módulo faz com o som, em [processamento.md](processamento.md).

## O problema

Um processador de áudio comum cria uma saída virtual, e cada aplicativo
precisa tocar nela. Quando a pessoa troca de fone no menu de som, o
aplicativo vai junto e perde o processamento.

O BigSound põe a cadeia dentro do próprio dispositivo de saída. A saída
escolhida no menu de som continua sendo a saída, e tudo o que toca nela
passa pela cadeia.

## As partes

```text
                    ~/.config/bigsound (arquivos, sob .lock)
                     ▲
 bigsound (CLI) ─────┤        bigsound sync (bigsound-sync.service,
 bigsound-app        │          a cada início do WirePlumber)
   bigsound-core     │
   bigsound-audio ───┴──────────► metadados bigsound-devices
                                  (enabled, entradas, revision)
                                              │
                    PipeWire ◄── WirePlumber + bigsound/processing.lua
                                  (põe em cada saída o grafo e os
                                   controles da sua entrada; publica
                                   listening nos metadados bigsound)
 páginas de mixer ─ bigsound-audio

 $XDG_RUNTIME_DIR/bigsound/faults ──► bigsound-faults.path
                                      └► bigsound notify-faults
                                         (notificação, enquanto há marca)
```

- **WirePlumber** carrega o script `bigsound/processing.lua` e a
  configuração `80-bigsound.conf`. O script é o único que escreve grafos e
  controles nos conversores das saídas. Enquanto a chave `enabled` dos
  metadados `bigsound-devices` vale `true`, ele põe no conversor de cada
  saída ALSA e Bluetooth o grafo de filtros que a entrada
  `device.<chave>` do dispositivo nomeia, e depois os controles dessa
  entrada. A chave é o `node.name` da saída, `::` e o nome da rota
  (`Route`) ativa da placa, a mesma que o pipewire-pulse mostra como porta
  ativa; trocar o conector (fone no lugar do alto-falante) troca a chave, e
  o script aplica a entrada da nova. O WirePlumber guarda esses metadados
  no seu diretório de estado, e o script não mexe em nenhum conversor antes
  de lê-los. Um conversor que o script vê pela primeira vez com o
  processamento desligado, ou num dispositivo em Som original, perde
  qualquer grafo que o PipeWire tenha guardado de antes. O grafo ocupa o
  lugar `audioconvert.filter-graph.7` do conversor, e o atraso de várias
  saídas (abaixo) o `audioconvert.filter-graph.8`: o PipeWire guarda as
  descrições dos grafos de um conversor numa tabela de 9 posições indexada
  por esse número, de 0 a 8, e roda primeiro o de número maior; as regras
  `node.filter-graph.rules` do WirePlumber numeram as suas a partir de 0, e
  o BigSound fica com as duas últimas. Versões anteriores punham o grafo no
  lugar 100 e o atraso no 101, que um PipeWire com essa tabela escreveria
  fora dela. O conversor de um nó que o WirePlumber não criou sobrevive a
  ele, então, enquanto roda o mesmo PipeWire em que uma delas rodou (que
  aceita esses números, e que o estado do script marca), cada partida do
  WirePlumber tira os dois lugares de cada conversor na primeira vez que o
  vê; em outro PipeWire o script nunca os escreve. Depois de
  aplicar, o script diz nos metadados `bigsound`, em `listening`, qual é a
  saída padrão, pela chave, o grafo que ela tem e o perfil que o Automático
  escolhe para ela.
- **O Automático** é decidido pelo script, também sem nenhum programa do BigSound rodando.
  Cada saída toca o perfil da última regra da seção `bigsound.rules` que a
  reconhece, pelas propriedades do nó, pela rota ativa e pelo que a pessoa
  disse dela (fone, ou aparelho para gravar ou transmitir: a entrada
  `output.<node.name>` de `bigsound-devices`). O perfil vem da seção
  `bigsound.profiles`, que guarda cada perfil incluído como o `bigsound-core` o
  monta numa entrada; um teste do cargo confere as duas. Uma entrada
  escolhida pela pessoa (`chosen`) vale sempre; uma escrita para o perfil
  do Automático (`automatic`) vale enquanto as regras escolhem esse mesmo
  perfil, e depois o script toca o perfil que as regras escolhem agora.
- **Os arquivos em `~/.config/bigsound`** guardam o estado: o processamento
  ligado ou não, o que cada dispositivo toca e o que a pessoa disse de cada
  saída, os perfis seus e os programas de **Voz**. Os metadados
  `bigsound-devices` são o espelho deles para o script: `enabled`, a
  entrada de cada dispositivo em que a pessoa deixou um ajuste ou uma
  escolha (no máximo os 16 de `device-controls.json`: o grafo, o modelo de
  cabeça, o ângulo, o valor de cada controle e se a pessoa escolheu o
  perfil), o que ela disse de cada saída, os programas lembrados em
  **Voz** (`voice.program.<programa>`) e `revision`. Um dispositivo sem
  entrada toca o que o Automático escolhe.
- **bigsound-core** é a biblioteca com o estado do BigSound que não
  depende de um serviço: lê e grava os arquivos de `~/.config/bigsound`,
  valida os perfis, incluídos e seus, dá o valor de cada controle, monta a entrada de
  cada dispositivo e diz o que escrever ou apagar em `bigsound-devices`.
  Só o módulo `sound` fala com o PipeWire, pela conexão do
  `bigsound-audio`; o `bigsound-audio` não depende do `bigsound-core`, e
  por isso outro programa pode ligar só a leitura do grafo. Todo programa que
  muda os arquivos passa pela mesma função: ela trava
  `~/.config/bigsound/.lock`, lê os arquivos de novo, aplica a mudança,
  grava o que mudou por substituição atômica e devolve ao programa as
  escritas do espelho, que ele publica antes de destravar. Se a publicação
  falha, os arquivos voltam ao que eram. Cada mudança soma um a `revision`,
  escrita por último, para quem acompanha os metadados saber que outro
  programa mudou o estado; os mesmos arquivos publicados de novo também
  somam, quando o espelho muda (perfis incluídos que o pacote mudou, um
  espelho que o WirePlumber perdeu). Um arquivo JSON de versão mais nova que a que o
  programa conhece é recusado, e nada é gravado.
- **bigsound** (a linha de comando) e **bigsound-app** (a janela) ligam
  `bigsound-core` e `bigsound-audio` e fazem o trabalho sozinhos, pelas
  mesmas funções: leem os arquivos e `listening` para mostrar o estado, e
  mudam os arquivos sob a trava (`bigsound-core::change`), publicando o
  espelho pelo `bigsound-core::sound` (`Sound`) e esperando o
  WirePlumber recebê-lo. As recusas que a pessoa pode resolver (nenhum
  dispositivo em uso, a configuração do BigSound não carregada no
  WirePlumber, um arquivo de versão mais nova, a trava presa por outro
  programa) têm cada uma o seu tipo, que a janela diz com as suas palavras.
  Nenhum dos dois pede a um serviço. Um arquivo SOFA vira
  modelo de cabeça num processo filho: o próprio `bigsound`, com o
  subcomando interno `build-head-model`, achado ao lado do programa que o
  inicia (`/usr/bin`, ou `target/release` nos testes). Ele lê o arquivo,
  limita a própria memória e o tempo de CPU, se confina com Landlock a
  escrever só na pasta nova onde monta os conjuntos, perde com um filtro
  seccomp o direito de abrir sockets e é morto depois de dois
  minutos; os conjuntos entram no lugar com um `rename` só quando estão
  todos prontos (`bigsound-core::heads`).
- **Nenhum processo do BigSound fica rodando.** O WirePlumber é o único
  que fica. Duas unidades do systemd do usuário fazem o resto, e nenhuma
  roda na tela de login (`ConditionUser=!@system`):
  `bigsound-sync.service` roda `bigsound sync` a cada início do WirePlumber
  (`WantedBy=`, `PartOf=` e `After=wireplumber.service`), no login e depois
  de um reinício. Ele espera até 10 s o WirePlumber criar os metadados do
  BigSound, publica de novo o espelho dos arquivos sob a trava (um espelho
  que o WirePlumber perdeu, arquivos mudados enquanto ele estava parado,
  perfis incluídos que o pacote mudou), liga ou desliga o filtro do **Voz**
  conforme os programas lembrados e termina. `bigsound-faults.path` é a
  outra; veja [Falhas dos plugins](#falhas-dos-plugins).
- **Os plugins LADSPA** (BigBass, BigClarity, BigSpace, BigCross, BigEq e
  BigLoud) processam o som dentro do PipeWire. A HRTF usa o convolver e o
  mixer embutidos do PipeWire.
- **bigsound-app** lê e muda o estado como a linha de comando. As páginas
  Programas, Saída, Entrada e Dispositivos leem e escrevem os volumes e
  destinos direto no PipeWire, pelo crate `bigsound-audio`. Um arquivo SOFA
  é montado fora do laço principal, pelo mesmo processo filho da linha de
  comando.

O PipeWire só carrega os plugins de um grafo de dispositivo a partir do seu
caminho LADSPA. Por isso o pacote instala os plugins em `/usr/lib/ladspa`.

## A cadeia

```text
aplicativos ─► BigBass ─► BigClarity ─► BigSpace ─► BigCross ─► HRTF ─► BigEq ─► Correção ─► BigLoud ─► hardware
```

A correção são dois nós do rótulo `big_correction`, que mora na mesma
biblioteca do BigEq (`libbig_eq.so`), um por canal (`correction_l` e
`correction_r`). Os controles dela vão na entrada de cada dispositivo como
os dos outros módulos: com uma correção, o pré-ganho e os quatro campos de
cada faixa; sem, só o pré-ganho e os ganhos em 0 dB, o que basta para as
faixas assentarem planas seja qual for a forma que guardam. Os perfis
incluídos na configuração levam esses valores planos também, para um
dispositivo que volta a tocar o perfil do Automático. A correção fica em
`corrections`, na entrada do dispositivo em `device-controls.json`
(`bigsound_core::correction`), e o arquivo do Equalizer APO é lido por
`bigsound_core::equalizer_apo`.

Durante o teste de audição, a janela escreve nos metadados, sem tocar nos
arquivos, a entrada da saída em uso com todos os módulos neutros, no mesmo
modelo de cabeça e ângulo (o grafo não recarrega), com a correção do fone
e sem o ajuste à audição; os tons (`AudioCommand::HearingTone`, de −80 a
−20 dBFS, num canal só) chegam assim a um ouvido só. Ao fim, ou ao
cancelar, a janela escreve de novo a entrada dos arquivos. Se a janela
cair no meio do teste, a próxima mudança de qualquer programa, ou o
`bigsound sync` do próximo início do WirePlumber, escreve a entrada dos
arquivos.

Cada saída processada tem a sua cópia da cadeia, com os controles do seu
perfil, para o caso de um aplicativo tocar direto nelas. Sem nenhum
programa do BigSound rodando, o script continua aplicando o que está nos
metadados: um dispositivo que volta, ou um conector trocado, recebe a
entrada escrita antes, e um dispositivo nunca visto, o perfil que o
Automático escolhe para ele.

Um grafo carregado começa com os valores do texto da configuração. Por
isso o script manda os controles da entrada numa segunda atualização dos
`Props`, logo depois da que carrega o grafo: o PipeWire descarta os
controles que chegam na mesma atualização do grafo. Depois disso, só vão
os controles que mudaram. Os ganhos dos mixers da HRTF mudam em até 16
passos de 15 ms, porque um mixer que salta de um ganho para outro estala;
uma entrada nova interrompe os passos que faltam e segue do ponto em que
eles estão. Trocar o modelo de cabeça ou o ângulo carrega o grafo de novo,
com os arquivos de resposta ao impulso do novo modelo e ângulo.

O volume do sistema é aplicado pelo próprio dispositivo, no mixer de
hardware quando ele existe, uma vez só. O grafo não aplica o volume de novo.

A seção `bigsound.device-caps` limita, pelo `device.api` da saída, o que o
grafo recebe, seja qual for a entrada ou o perfil: cada controle de `max`
fica no máximo no seu valor, cada um de `min` no mínimo, e `original` é o
grafo que o Som original carrega. Os codecs Bluetooth saturam um sinal em
fundo de escala (SBC e aptX acima de 0 e −0,5 dBTP, AAC acima de
−1,5 dBTP), por isso uma saída Bluetooth mantém o limitador ligado, com o
teto em no máximo −1,5 dB, e no Som original o grafo do limitador. O script
publica a seção nos metadados `bigsound`, em `device-caps`, e `bigsound status`,
a janela e `bigsound doctor` a usam para dizer o que o grafo de fato tem.

## Som original

Um dispositivo em Som original (o perfil `original`) não carrega a cadeia.
A sua entrada em `bigsound-devices` nomeia o grafo `original`, e o script
tira o grafo do conversor, ou nem o põe, e não manda controle nenhum; num
dispositivo Bluetooth o script carrega no lugar a seção
`bigsound.limiter-graph` da configuração, só o BigLoud com o limitador em
−1,5 dB. Cada escrita do espelho põe as entradas antes de `enabled`, e o
WirePlumber as guarda quando reinicia, para que um dispositivo em Som
original não receba a cadeia nem por um instante, nem quando volta sem
nenhum programa do BigSound rodando.

A linha de comando e a janela recusam mudar os controles enquanto o
dispositivo em uso está em Som original. As regras do Automático escolhem Som original para uma placa
no perfil pro-audio (`device.profile.pro` no nó), a não ser que a pessoa
tenha dito que é um fone, e para uma saída que a pessoa disse usar para
gravar ou transmitir.

## Várias saídas ao mesmo tempo

Tocar em mais de um lugar não cria uma saída virtual. O script
`bigsound/multi-output.lua` lê a entrada `multi-output` de
`bigsound-devices`, `{"outputs": [<node.name>...], "sync_ms": <ms>}`, que
existe enquanto a pessoa escolheu duas saídas ou mais (`multi_output` em
`device-controls.json`, até 8, com o acerto de −200 a 200 ms). Cada fluxo
de reprodução que o WirePlumber ligou à saída padrão ganha, do script, um
link de cada porta para a porta do mesmo canal de cada outra saída
escolhida. Um fluxo com destino próprio (`target.object` nos metadados
`default`, que a página Programas e o `state-stream.lua` escrevem, ou nas
propriedades) fica só no seu destino. Os links acompanham fluxos, saídas e
a saída padrão; sem a entrada, o script tira só os links que fez.

Enquanto a entrada existe, cada saída que toca junto tem no conversor o
`delay` embutido do PipeWire (a seção `bigsound.sync-graph`), num lugar
próprio, `audioconvert.filter-graph.8`, acima do grafo do BigSound, que
continua rodando: carregar o atraso não recarrega a cadeia. O atraso de cada
saída é a latência da mais lenta menos a sua, lida do parâmetro `Latency`
das portas de entrada (a latência que vai até o hardware), mais `sync_ms`
nas saídas que não são a padrão, menos o que todas esperariam, até
`max-delay` (0,5 s). O script relê a latência quando os parâmetros de uma
porta mudam, sem temporizador; uma latência ou um `sync_ms` novo muda só o
controle `Delay (s)`. O `delay` não informa latência própria, então o atraso
não volta para a conta. Um conversor que o script vê pela primeira vez num
início do WirePlumber perde um atraso que tenha ficado de antes.

A latência informada é a que o PipeWire conhece: o buffer da placa e o
atraso do codec Bluetooth que o BlueZ declara. O que a caixa de som ou a TV
acrescenta depois disso ninguém informa, e é para isso que serve o acerto da
sincronia.

## A referência do cancelamento de eco

O cancelamento de eco do filtro de microfone usa como referência o que o
alto-falante toca, lido do monitor do dispositivo. O monitor fica antes do
grafo do BigSound. Com os módulos não lineares (grave sintético, realce de
agudos, compressor), essa referência não bate com o som que sai, e parte do
eco volta para a chamada.

Por isso o mesmo grafo roda também no fluxo de referência do cancelador
(`echo-cancel-sink`) enquanto o processamento está ligado, com a entrada do
dispositivo a que ele está ligado, ou da saída padrão enquanto não está
ligado a nenhuma saída (o filtro de outro aplicativo, ou nada ainda). Sem
cancelamento de eco esse fluxo não existe, e nada muda. A medida do eco removido em cada caso está em
[VALIDATION.md](VALIDATION.md#echo-canceller-reference).

## O dispositivo escolhido sem portas

No início da sessão, o PipeWire da tela de login pode ainda segurar uma
placa enquanto o da pessoa começa, e o nó que essa placa cria vem sem
portas: o WirePlumber passa a tocar em outro lugar a sessão inteira, com a
escolha da pessoa ainda de pé. O script `bigsound/reopen-chosen.lua`, em
qualquer área de trabalho, olha uma vez por início do WirePlumber a saída e
a entrada que `default.configured.audio.sink` e
`default.configured.audio.source` nomeiam: 2 s depois de o nó aparecer, se
ele ainda está lá sem portas, o script põe a placa no perfil `off` e a
devolve ao perfil em que estava. Nenhum dos dois é salvo, então o
WirePlumber nunca guarda a placa desligada. Uma placa com portas não é
tocada.

## Voz mais clara

Nenhum processo do BigSound fica rodando para o **Voz**. As regras moram no
`bigsound-core` (`voice`), que a janela e o comando usam:

- Um programa lembrado (`voice-programs.json`) vira a entrada
  `voice.program.<programa>` = `1` do espelho `bigsound-devices`, gravada
  com o arquivo, sob a mesma trava (`Sound::change`). O WirePlumber guarda o
  espelho entre reinícios.
- A escolha de um fluxo (uma aba) só existe enquanto a janela está aberta: a
  janela grava `voice.stream.<object.serial>` = `1` ou `0` nos metadados
  `bigsound`, que não sobrevivem a um reinício do WirePlumber, e apaga as
  suas entradas quando o fluxo acaba e quando ela fecha. Uma janela que não
  fecha direito deixa as entradas para trás; o script apaga a de cada fluxo
  que acaba.

O script `bigsound/voice-cleanup.lua` lê essas entradas quando o WirePlumber
liga um fluxo (a do fluxo vale mais que a do programa), e manda os fluxos
escolhidos para a saída `output-biglinux` do filtro de voz.

O `processing.lua` carrega o filtro dentro do WirePlumber enquanto algum
programa é lembrado ou algum fluxo é escolhido, e enquanto a entrada
`voice-filter` que o filtro de microfone publica no espelho deixa (a chave
geral dele ligada). São dois objetos: a saída `output-biglinux`, um nó
`support.null-audio-sink` do próprio script, e atrás dela um
`libpipewire-module-filter-chain` como `LocalModule`, que lê o monitor da
saída, roda o grafo de voz do modelo escolhido (o mesmo de
`bigsound.capture-graphs`, misturado num canal só em mono, ou uma vez por
lado em estéreo) com os controles da entrada, e toca no aparelho em uso.
Outro modelo, modo de canais ou controle recarrega só a cadeia, depois de
500 ms sem mudança: a saída fica, e os fluxos dentro dela também, porque o
Chromium pausa a página quando a saída some. Sem nada escolhido, os dois
saem.

Uma marca de falha num plugin do grafo recusa a cadeia; o canário conta
cada carga e cada partida dela como `voice-filter` e marca o modelo depois
de duas que não rodaram 5 s, porque uma falha dentro do WirePlumber não
deixa arquivo. Recusada ou sem carregar, a cadeia leva a saída junto, e os
fluxos tocam sem filtro no aparelho em uso. O `processing.lua` diz em
`cleaning`, nos metadados `bigsound`, se o filtro está carregado e por quê;
a janela, `bigsound voice status`, `bigsound status` e `bigsound doctor`
leem dali. Os ajustes do filtro (modelo, intensidade, canais) continuam do
filtro de microfone: a janela e `bigsound voice set` rodam o
`biglinux-microphone-cli set` que está ao lado do programa, que grava e
publica a entrada de novo.

Mover o fluxo pelos metadados `default` faria o WirePlumber lembrar o
destino por aplicativo, e todas as abas do navegador iriam junto. Por isso o
BigSound faz o roteamento com os seus próprios metadados.

## O filtro de microfone

O filtro de ruído do microfone vive no mesmo repositório e no mesmo pacote,
com processos e ajustes próprios:

```text
 janela do BigSound        applet do Plasma   bigsound voice / Voz
          │                       │                    │
          └──────────► biglinux-microphone-cli ◄───────┘
                       (ajustes do microfone e do
                        filtro de voz, reconciliação)
                                  │ ~/.config/biglinux-microphone
                                  │   settings.json
                                  ├──► capture, microphone, echo-cancel e
                                  │    voice-filter em bigsound-devices
                                  ▼
     biglinux-microphone-cli agc (-agc), sob pedido

 WirePlumber + bigsound/processing.lua (carrega o cancelador de eco e o
                                        filtro de voz)
              + biglinux/echo-cancel-routing.lua
              + biglinux/output-filter-not-default.lua
```

- **`biglinux-microphone.service`** roda `biglinux-microphone-cli
  autostart` a cada início do WirePlumber (`WantedBy=wireplumber.service`),
  e nunca para uma conta de sistema ou de tela de login
  (`ConditionUser=!@system`). O comando aposenta o que versões antigas
  deixaram na conta, publica os ajustes e inicia ou para a unidade do nível
  automático; com ela parada, nada do filtro fica rodando. Uma mudança feita pela janela, pelo applet ou pelo
  `biglinux-microphone-cli set` se aplica no mesmo comando, que depois
  publica as entradas dos microfones (veja "O filtro dentro dos
  microfones").
- **O cancelador de eco roda dentro do WirePlumber.** O comando publica a
  entrada `echo-cancel` (o modo e as opções experimentais do GTCRN), e o
  `processing.lua` carrega o `libpipewire-module-echo-cancel` como
  `LocalModule` quando o modo é `on`, ou `auto` com uma saída que o
  microfone ouve: não com fones ou headset, pelo form factor ou pela porta
  da saída em uso. Ele captura o microfone padrão como filtro inteligente
  (`filter.smart.target`) e recarrega quando a saída, a porta ou o
  microfone mudam, depois de 500 ms sem mudança. Uma falha do GTCRN
  derruba o WirePlumber, que reinicia pela unidade dele; o canário conta
  cada carga e marca `fault.spa_aec_gtcrn` depois de duas que não rodaram
  5 s, e com a marca o cancelador não carrega. O `processing.lua` diz em
  `canceller`, nos metadados `bigsound`, se o cancelador está carregado e
  por quê.
- **A política do WirePlumber** liga a captura do cancelador ao microfone
  de que o `echo-cancel-source` é o filtro inteligente, prende a referência
  do cancelador a uma saída física e não deixa o filtro de saída
  `output-biglinux` virar a saída padrão. Enquanto o cancelador roda, quem
  grava desse microfone grava do `echo-cancel-source`, e o `processing.lua`
  põe o grafo do microfone no conversor dele, depois do cancelamento: um
  grafo por microfone, num nó só.
- **A janela é a do BigSound**: a página **Falar** e o ⌄ de cada
  microfone leem e mudam tudo pelo `biglinux-microphone-cli` que está ao
  lado do programa. O applet do Plasma roda o mesmo comando (`status` e
  `set mic on|off`), e o **Abrir ajustes…** dele roda `bigsound-app
  --input`, que abre a janela em Falar. O applet e o nome da saída do
  filtro de voz traduzem pelo domínio `biglinux-microphone`, separado do
  `bigsound`.
- **O Voz** usa o filtro de voz que o `processing.lua` carrega (veja
  "Voz mais clara"), com a chave geral do filtro de microfone ligada ou
  não.

Os ajustes ficam em `~/.config/biglinux-microphone`. A
[documentação do filtro](microphone/README.md) descreve cada parte.

## O laço de dados dos microfones

O PipeWire roda o processamento de cada dispositivo num laço de dados, uma
thread de tempo real. Com um laço só, um grafo que atrasa num microfone
atrasa todas as saídas. O arquivo
`/usr/share/pipewire/pipewire.conf.d/60-bigsound-capture-loop.conf` cria um
segundo laço, `data-loop.capture` (o PipeWire mostra o nome cortado em
`data-loop.captu`), e põe nele os microfones ALSA (`media.class`
`Audio/Source` com `device.api` `alsa`). Todo nó que não nomeia laço vai para
`data-loop.0`, a classe `data.rt`: sem essa regra, o PipeWire 1.6.10 punha o
temporizador das saídas e o `Dummy-Driver` no laço dos microfones. Um grafo
que liga um microfone a uma saída (a referência do cancelador de eco, ouvir a
própria voz) continua seguindo o microfone, que é quem conduz o grafo. Os
microfones Bluetooth são nós do WirePlumber e ficam no laço dele.

O PipeWire lê o arquivo quando inicia: instalar ou mudar o arquivo vale a
partir do próximo início do PipeWire (sair e entrar na sessão, ou
`systemctl --user restart pipewire.service`). O `install.sh` o põe em
`~/.config/pipewire/pipewire.conf.d/`.

## O filtro dentro dos microfones

O filtro de ruído roda dentro do conversor de cada microfone, como a cadeia
nas saídas. O `processing.lua` age enquanto a chave `microphone` de
`bigsound-devices` vale `1`: cada microfone ALSA recebe o grafo `voice` da
seção `bigsound.capture-graphs` do modelo de ruído escolhido (num microfone
mono; num estéreo, os dois canais somados, filtrados uma vez e copiados de
volta), com a cadeia inteira do app do microfone (modelo de ruído,
equalizador, o BigDeEsser, que comprime só a faixa de 5 a 9 kHz do chiado
do S, e o BigLoud como compressor e limitador; os dois passa-altas e
a porta `noisegate` do próprio PipeWire, que o grafo divide com o filtro
Voz, ficam abertos no microfone), e depois os controles da entrada
`capture.<chave>` do microfone, com a chave feita como a das saídas, ou da
entrada `capture`, que vale para todo microfone sem entrada própria. Cada
configuração do app chega ao grafo como um controle, sem recarregá-lo.

Quem escreve essas chaves é o app do microfone: o `pipeline::capture` do
`biglinux-microphone` as monta do `settings.json`, e o
`biglinux-microphone-cli` as publica depois de cada mudança das
configurações, pelo `Sound::change_mirror` do `bigsound-core`, sob a trava
dos arquivos do BigSound e depois de soltar a trava das suas configurações:
as duas nunca ficam presas juntas, e as configurações são lidas de novo sob
a trava do BigSound, de modo que quem publica por último leu o arquivo mais
novo. O `bigsound sync` as publica de novo a cada início do WirePlumber. O
`biglinux-microphone` depende do `bigsound-core`, que nunca depende dele de
volta; o `bigsound-cli` chega ao renderizador por ele.

Um microfone pode ter a sua própria cadeia: filtro de ruído, modelo,
intensidade, equalizador, compressor e de-esser; o cancelamento de eco e a chave
geral continuam do app. O `microphone-chains.json` em `~/.config/bigsound`
guarda, pela chave do microfone, a cadeia inteira de cada um que a tem, nas
seções do `settings.json` (`noise_reduction`, `compressor`, `deesser` e
`equalizer`);
um microfone sem ela segue o app, e as seções `gate` e `hpf` de um arquivo
mais antigo são ignoradas. O arquivo é do BigSound (versão, trava, troca atômica), e o
conteúdo, do app do microfone, que monta uma entrada `capture.<chave>` por
cadeia guardada e apaga as outras, ligados ou não os microfones. Quem muda
uma cadeia é o `biglinux-microphone-cli microphone set <chave> <ajuste>
<valor>...`, que parte das configurações do app quando o microfone ainda
segue o app, e `microphone reset <chave>` volta ao app; os dois gravam o
arquivo e publicam sob a trava do BigSound. `microphone show` diz cada
cadeia nas palavras do `set`, e `microphone render` imprime a entrada que um
ajuste daria, sem gravar nada: a janela do BigSound a publica a cada passo
de um controle arrastado e grava quando ele para. Uma mudança no app refaz
a entrada `capture` e deixa as próprias como estão.

As configurações do app, que todo microfone sem cadeia própria segue, mudam
pelo `biglinux-microphone-cli set <ajuste> <valor>...`, que aceita vários
pares e grava todos ou nenhum. `show` as diz nas palavras do `set`: a chave
geral `mic`, o modo do cancelamento de eco `echo`, a porta de voz
`voice-gate` do modelo escolhido, a sensibilidade dela `voice-sensitivity` e
a cadeia, e `dfn3-tuned` diz se o DFN3 está escolhido com `dfn-snr-gate`,
`dfn-post-filter` ou `dfn-startup-mute` fora do padrão; `render` imprime a
entrada `capture` que um ajuste daria, sem gravar nada. A seção
"Filtros de todos os microfones" da Entrada as usa como o ⌄ de cada
microfone usa as suas.

O volume de cada microfone também é do app, que o guarda pelo `node.name`.
`biglinux-microphone-cli calibrate [quick|position] [<node.name>]` ouve a
pessoa falar até ouvir 3 segundos de voz, com o filtro de ruído em 100 % e o
detector de voz ligados só durante a medição, e grava o volume em que o
microfone ficou; enquanto ouve, imprime uma linha
`{"step":"listening","voice_seconds":…,"wanted_seconds":3.0}` a cada décimo
de segundo de voz:
`quick`, o padrão, começa uma rodada e acerta o volume do dia a dia;
`position` mede outro lugar de onde a mesma pessoa fala e alarga a faixa em
que o nível automático trabalha. Um SIGTERM durante a medição a cancela e
devolve o volume. `level-range <mín%> <máx%>|off [<node.name>]` desenha essa
faixa à mão, e `off` desiste de seguir a voz. Sem `<node.name>`, os dois
valem para o microfone padrão. `listen-back <node.name>` toca o microfone na
saída em uso dois segundos depois, até a entrada padrão do comando fechar ou
chegar um SIGTERM. No ⌄ de um microfone, **Ajustar volume** roda `calibrate
quick` com o `node.name` dele, **Seguir minha voz** grava a faixa com
`level-range`, e **Ouvir o microfone** roda o `listen-back` e fecha a
entrada dele para parar, o que também acontece quando a janela sai. O
`microphone_leveling` do `bigsound-core` lê do `settings` se houve medição e
qual é a faixa. O nível automático segue só o microfone em uso.

Sem `settings.json`, as configurações padrão valem: o filtro DFN3 liga em
todo microfone, também para quem nunca teve o pacote do filtro. Com a
redução de ruído e os outros efeitos desligados, a entrada `capture` diz
`original` e nenhum grafo carrega. A antiga fonte `mic-biglinux` não existe
mais: o `bigsound sync` apaga o microfone padrão escolhido que ainda a
nomeie, e o filtro de cada microfone e o AGC dizem se a voz está filtrada
pelo `capturing`.

Um microfone num perfil pro-audio fica sem grafo (`bigsound.capture-rules`).
Com a chave desligada, o script não mexe no conversor de nenhum microfone, a
não ser para tirar um grafo que ele mesmo pôs. Ele diz em `capturing`, nos
metadados `bigsound`, o que cada microfone tem.

## Só a minha voz (VoxLock)

`voxlock` é um terceiro modelo de ruído, só dos microfones: o plugin
`voxlock_native_raw` do pacote opcional `voxlock-native`, que mantém a voz
de uma pessoa e tira as outras vozes junto com o ruído. O grafo `voxlock` de
`bigsound.capture-graphs` o põe onde ficam o DFN3 e o DPDFNet, com a entrada
`Raw` ligada ao microfone como ele chega: é nela que a porta de voz do
plugin escuta, baixa as pausas e deixa a rede descansar. O plugin não tem
limite de atenuação, então a intensidade (`mic-intensity`) não chega a ele,
e não tem como deixar o som passar: com o filtro de ruído desligado e outro
filtro ligado, toca o grafo do DFN3 a 0 dB. O filtro **Voz** dos programas
recusa o modelo.

A voz fica em `~/.local/share/voxlock-native/voice.f32` (f32 cru, 16 kHz,
mono, de 3 a 30 s), que o plugin lê quando uma instância começa; sem o
arquivo ele aprenderia quem falasse primeiro. Por isso o
`biglinux-microphone-cli set model voxlock` (e o `microphone set <chave>
model voxlock`) recusa, com a causa na linha de erro e um código de saída
próprio, sem o pacote (`voxlock-not-installed`, 10), num computador que não
separa em tempo real (`voxlock-not-realtime`, 11) e sem voz gravada
(`voxlock-no-voice`, 12). Uma configuração que já diz `voxlock` sem o plugin
ou sem a voz toca o DFN3, e a entrada do microfone diz o motivo em
`fallback` (`voxlock-plugin-missing` ou `voxlock-voice-missing`), que o
script repete em `capturing` e o `status` do aplicativo mostra em
`model_fallback`. Uma versão sem o modelo lê o número 14 do `settings.json`
como DFN3.

`voice-print show` diz, em JSON, se o modelo pode ser escolhido: `installed`,
`realtime` com `cpu_seconds_per_minute` e `realtime_limit`, `voice` e
`error`. O tempo real é medido uma vez, fora do áudio: o `voxlock-isolate`
do pacote separa 6 s de ruído numa thread, e o tempo de CPU dele, lido de
`/proc`, vira segundos de CPU por minuto de som; até 48 conta como tempo
real. O número fica em `~/.cache/biglinux-microphone/voxlock-speed.json`
com o tamanho e a data do plugin, e uma atualização do pacote mede de novo.

`voice-print record <node.name>` grava a voz daquele microfone, sem os
filtros dele: durante a gravação a entrada do microfone diz `original` e
nenhum microfone toca o VoxLock, e a publicação que vem depois carrega os
grafos de novo, que é quando o plugin lê a voz nova. O `pw-cat` entrega o
som a 16 kHz, e ficam os trechos de 50 ms em que a medida de fala da
calibração ouve alguém falando (o pico pelo menos 6 dB acima do ruído, com o
ritmo de sílabas); um ruído constante nunca conta, mas outra pessoa ou uma
TV contam como voz. Ele para com 6 s de voz ou 20 s de som, imprime uma
linha JSON por passo (`preparing`, `listening` com `voice_seconds`,
`wanted_seconds`, `elapsed_seconds`, `limit_seconds` e `too_quiet`, depois
`saved` ou `failed` com `cause`) e troca o arquivo de uma vez, só para o
dono (0600, pasta 0700), sem seguir link. Menos de 3 s de voz falha como
`voice-too-short` (13); um SIGTERM ou a entrada padrão fechada cancela
(`cancelled`, 14); nos dois casos a voz anterior fica. `voice-print delete`
passa para `dfn3` as cadeias que escolheram `voxlock`, a de todos e a de
cada microfone, publica e só então apaga o arquivo.

Uma falha do plugin segue o caminho das outras: a marca
`fault.voxlock_native_raw`, o microfone sem filtro e **Tentar de novo**. O
`bigsound doctor` não conta o plugin que falta como problema.

## Nada roda enquanto nada muda

A linha de comando roda só enquanto faz o que pediram, e `bigsound sync`
só a cada início do WirePlumber. `bigsound notify-faults` roda só enquanto
uma falha de plugin ou a notificação dela dura, parado na espera do inotify
e do barramento. Fora disso, só o
systemd observa a pasta de falhas. O script do WirePlumber reage às mudanças desses metadados,
das rotas das placas e da saída padrão; o único temporizador dele é o dos
passos dos ganhos da HRTF, que existe só enquanto eles mudam. O
`multi-output.lua` não tem temporizador: reage aos links, nós e portas que
aparecem e somem, à saída padrão e aos parâmetros das portas das saídas que
tocam juntas.

A janela acompanha, no grafo que a sua conexão do `bigsound-audio` já lê,
`revision` em `bigsound-devices`, `listening` e `device-caps` nos metadados
`bigsound`, e os arquivos de falha dos plugins por inotify; quando um muda,
ela lê os arquivos e os metadados `bigsound` de novo, cada objeto numa
conexão só sua, porque uma leitura que fica aberta pode perder uma mudança
feita enquanto outro programa liga o objeto. O nó do dispositivo em uso
(se toca, o tipo de saída) vem a cada leitura do grafo. Nada disso tem
temporizador.

Nenhuma trava, leitura de arquivo ou ida e volta ao PipeWire espera na
thread do GTK: tudo roda numa thread do GIO e volta pelo laço principal, e
uma leitura mais antiga que outra já pedida é descartada. As escritas vão
numa fila, uma de cada vez e na ordem em que a pessoa as fez, cada uma
lendo de novo os arquivos e `listening` sob a trava, e movimentos seguidos
de uma barra viram uma escrita só. Enquanto a pessoa arrasta uma barra, a
janela escreve a entrada do dispositivo em uso direto no espelho, e o som
acompanha o arraste; os arquivos são gravados, sob a trava, quando a barra
para por 300 ms. Se uma escrita falha, a janela diz por quê, a entrada do
espelho volta ao que os arquivos guardam e os controles voltam ao último
estado lido.

Um perfil chega ao grafo numa única escrita da entrada do dispositivo. Se
ela falha, os arquivos voltam ao que eram, e os controles e o perfil
confirmados continuam.

## Medidores de nível

Os medidores das páginas de mixer só existem para as faixas da página à
vista, numa saída que toca ou numa entrada que algum programa grava. Com a
janela minimizada ou em outra página, nenhum medidor existe e nada é
medido.

Cada leitura traz a maior amostra desde a anterior, então nenhum pico se
perde entre duas. A marca de "alto demais" (`ClipMarks`, em
`bigsound-audio`) acende quando uma leitura chega a 0,999 do fundo de
escala e fica acesa até a janela apagá-la. Ela é calculada na janela, a
partir das leituras: nada muda na thread de áudio, e nenhum temporizador
roda por ela. O monitor de uma saída fica antes da cadeia, por isso a marca
só diz algo de uma entrada ou de uma saída em Som original.
Os números estão em [VALIDATION.md](VALIDATION.md#cost-at-rest).

## Falhas dos plugins

Um plugin captura os próprios erros internos: a instância que falha passa o
som sem processar, e o dispositivo continua tocando. Enquanto a instância
existe, um arquivo em `$XDG_RUNTIME_DIR/bigsound/faults/` guarda o nome do
plugin. A janela e `bigsound status` mostram as falhas cujo processo ainda
roda. A unidade `bigsound-faults.path` do systemd observa a pasta e, enquanto
ela tem algum arquivo, mantém rodando `bigsound notify-faults`: ele apaga os
arquivos de processos que já acabaram e, com a janela fechada (o nome
`com.bigcommunity.BigSound` sem dono no barramento), manda uma notificação da
área de trabalho por módulo que falha, uma vez enquanto a falha durar. A
notificação fica enquanto a marca fica (veja abaixo): o botão **Tentar de
novo** dela apaga as marcas e a retira. Quando não resta falha nem
notificação, ele termina; o systemd confere a pasta de novo nessa hora, então
uma falha que chega enquanto ele termina o inicia outra vez. Clicar na
notificação abre a janela pelo `systemd-run`, fora da unidade.

O `bigsound notify-faults` também marca o plugin que falhou em
`bigsound-devices`, como `fault.<label>` (o label LADSPA do plugin, como
`big_loud` ou `deep_filter_net3_rs_mono`), sob a trava dos arquivos. Enquanto
a marca existe, o `processing.lua` não carrega nenhum grafo com o plugin: uma
saída toca em Som original (num Bluetooth, o limitador, se ele não for o
plugin marcado), um microfone fica sem grafo, e `listening` e `capturing`
dizem o plugin em `fault`. A marca fica até a pessoa rodar
`bigsound reset-faults` ou usar **Tentar de novo**, na janela ou na
notificação, que fazem a mesma mudança (`bigsound_core::faults::reset`). Um plugin que derruba o PipeWire não deixa arquivo;
para ele, o script conta no estado `bigsound-canary` do WirePlumber, gravado
na hora, cada vez que um microfone com o grafo sai de suspenso, e desconta 5
segundos depois. Duas partidas seguidas que não chegaram aos 5 segundos marcam
o plugin na terceira.

## Onde ficam os dados

| Arquivo | Conteúdo |
|---|---|
| `~/.config/bigsound/.lock` | a trava que todo programa que muda os arquivos desta pasta segura enquanto muda |
| `~/.config/bigsound/enabled` | `0` quando a pessoa desligou o processamento |
| `~/.config/bigsound/profiles/` | os perfis seus e os próprios em arquivo |
| `~/.config/bigsound/device-controls.json` | ajustes por dispositivo, dos 16 mais recentes, com a correção do fone e o ajuste à audição de cada um, e o que a pessoa disse de cada saída (fone, aparelho para gravar, pergunta dispensada), das 32 mais recentes, e as saídas que tocam ao mesmo tempo com o acerto da sincronia |
| `~/.config/bigsound/voice-programs.json` | programas lembrados em **Voz** |
| `~/.local/share/bigsound/hrtf/<sha256>/` | modelos de cabeça montados de arquivos SOFA |
| `~/.local/state/wireplumber/bigsound-devices` | cópia que o WirePlumber guarda dos metadados `bigsound-devices`: `enabled`, a entrada de cada dispositivo, o que a pessoa disse de cada saída, `revision`, e a chave `microphone` com a entrada `capture` de todos os microfones e as entradas `capture.<chave>` de cada um |
| `/usr/share/bigsound/profiles/` | perfis incluídos no pacote |
| `/usr/share/bigsound/hrir/` | respostas ao impulso da KU100 e da KEMAR |
| `~/.config/biglinux-microphone/settings.json` | ajustes do filtro de microfone |
| `~/.local/share/voxlock-native/voice.f32` | a voz gravada para o modelo `voxlock`, só do dono; o plugin do `voxlock-native` a lê |
| `~/.cache/biglinux-microphone/voxlock-speed.json` | a medida de tempo real do VoxLock neste computador, refeita quando o plugin muda |
