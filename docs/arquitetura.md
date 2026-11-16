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
 bigsound-app ──┐                    pactl -f json subscribe
 bigsound (CLI) ┼─ D-Bus ─► bigsound-daemon ◄──────────────── pipewire-pulse
                │               │  escreve enabled nos metadados
                │               │  bigsound-devices (pw-metadata)
                │               │  escreve os controles (pw-cli, Props)
                │               ▼
                │           PipeWire ◄── WirePlumber + bigsound/processing.lua
                │               ▲         (carrega o grafo em cada saída
                │               │          enquanto enabled vale true)
 páginas de mixer ─ bigsound-audio
```

- **WirePlumber** carrega o script `bigsound/processing.lua` e a
  configuração `80-bigsound.conf`. Enquanto a chave `enabled` dos metadados
  `bigsound-devices` vale `true`, o script põe o grafo de filtros do
  BigSound no conversor de cada saída ALSA e Bluetooth. O WirePlumber
  guarda esses metadados no seu diretório de estado, e o script não mexe em
  nenhum conversor antes de lê-los. Um conversor que o script vê pela
  primeira vez com o processamento desligado, ou num dispositivo em Som
  original, perde qualquer grafo que o PipeWire tenha guardado de antes.
- **bigsound-daemon** escreve `enabled` ao ligar ou desligar o
  processamento, e ao iniciar escreve o valor guardado em
  `~/.config/bigsound/enabled`. Só ele escreve em `bigsound-devices`. Ele
  guarda os controles e os perfis, e envia a cada grafo os controles do
  seu dispositivo pelos `Props` do nó. O serviço não processa amostras.
- **Os plugins LADSPA** (BigBass, BigClarity, BigSpace, BigCross, BigEq e
  BigLoud) processam o som dentro do PipeWire. A HRTF usa o convolver e o
  mixer embutidos do PipeWire.
- **bigsound-app** e **bigsound** são clientes D-Bus do serviço
  (`com.bigcommunity.BigSound1`). As páginas Programas, Saída, Entrada e
  Placas de som leem e escrevem os volumes e destinos direto no PipeWire,
  pelo crate `bigsound-audio`, sem passar pelo serviço; só **Voz** passa por
  ele.

O PipeWire só carrega os plugins de um grafo de dispositivo a partir do seu
caminho LADSPA. Por isso o pacote instala os plugins em `/usr/lib/ladspa`.

## A cadeia

```text
aplicativos ─► BigBass ─► BigClarity ─► BigSpace ─► BigCross ─► HRTF ─► BigEq ─► BigLoud ─► hardware
```

Cada saída processada tem a sua cópia da cadeia, com os controles do seu
perfil. A saída padrão recebe os controles ao vivo; as outras, os do seu
próprio perfil, para o caso de um aplicativo tocar direto nelas.

O volume do sistema é aplicado pelo próprio dispositivo, no mixer de
hardware quando ele existe, uma vez só. O grafo não aplica o volume de novo.

## Som original

Um dispositivo em Som original (o perfil `original`) não carrega a cadeia.
O serviço diz isso ao script nos metadados `bigsound-devices`, do mesmo
jeito que nomeia o modelo de cabeça de cada grafo:
`hrtf.model.<object.serial>` vale `original`, e o script tira o grafo do
conversor, ou nem o põe; num dispositivo Bluetooth vale `limiter`, e o
script carrega a seção `bigsound.limiter-graph` da configuração, só o
BigLoud com o limitador em −1,5 dB. O script responde nos metadados
`bigsound`, em `hrtf.loaded.<object.serial>`, como para um modelo de
cabeça. Antes de ligar o processamento, o serviço já escreve esses nomes,
e o WirePlumber os guarda quando reinicia, para que um dispositivo em Som
original não receba a cadeia nem por um instante.

O serviço não envia controles a um dispositivo em Som original, e recusa
mudá-los enquanto ele é o dispositivo em uso. O Automático escolhe Som
original para uma placa no perfil pro-audio (`device.profile.pro` no nó) e
para uma saída que a pessoa disse usar para gravar ou transmitir.

## A referência do cancelamento de eco

O cancelamento de eco do aplicativo de microfone usa como referência o que o
alto-falante toca, lido do monitor do dispositivo. O monitor fica antes do
grafo do BigSound. Com os módulos não lineares (grave sintético, realce de
agudos, compressor), essa referência não bate com o som que sai, e parte do
eco volta para a chamada.

Por isso o mesmo grafo roda também no fluxo de referência do cancelador
(`echo-cancel-sink`) enquanto o processamento está ligado, com os controles
ao vivo do dispositivo que ele escuta. Sem cancelamento de eco esse fluxo não
existe, e nada muda. A medida do eco removido em cada caso está em
[VALIDATION.md](VALIDATION.md#echo-canceller-reference).

## Destacar a voz

O serviço grava as escolhas de **Voz** nos metadados `bigsound` do PipeWire.
O script `bigsound/voice-cleanup.lua` lê essas escolhas quando o WirePlumber
liga um fluxo, e manda os fluxos escolhidos para o filtro `output-biglinux`
do aplicativo de microfone. O serviço liga e desliga o filtro pelo
`biglinux-microphone-cli`.

Mover o fluxo pelos metadados `default` faria o WirePlumber lembrar o
destino por aplicativo, e todas as abas do navegador iriam junto. Por isso o
BigSound faz o roteamento com os seus próprios metadados.

## Nada roda enquanto nada muda

O serviço reage aos eventos de `pactl -f json subscribe`, agrupados por
250 ms numa única reconciliação, e não tem temporizador. Cada
reconciliação confere `enabled` em `bigsound-devices`, aplica o perfil do
dispositivo padrão e confere os controles de cada grafo.

A janela acompanha o serviço pelo sinal D-Bus `StateChanged`, sem consultas
periódicas, e lê o estado inteiro com uma chamada `GetState`.

Nenhuma chamada D-Bus espera na thread do GTK. As escritas vão numa fila,
uma de cada vez e na ordem em que a pessoa as fez, e movimentos seguidos de
uma barra viram uma escrita só. Se uma escrita falha, os controles voltam ao
valor que o serviço confirmou.

Um perfil chega ao grafo numa única atualização de `Props`. Se ela falha, o
serviço mantém os controles e o perfil confirmados.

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
plugin. O serviço observa essa pasta e informa as falhas cujo processo ainda
roda; a janela e `bigsound status` mostram o aviso. Com a janela fechada (o
nome `com.bigcommunity.BigSound` sem dono no barramento), o serviço manda uma
notificação da área de trabalho por módulo que falha, uma vez enquanto a falha
durar, e a retira quando ela acaba; clicar nela abre a janela.

## Onde ficam os dados

| Arquivo | Conteúdo |
|---|---|
| `~/.config/bigsound/enabled` | `0` quando a pessoa desligou o processamento |
| `~/.config/bigsound/profiles/` | presets e perfis próprios |
| `~/.config/bigsound/device-controls.json` | ajustes por dispositivo, dos 16 mais recentes, e o que a pessoa disse de cada saída (fone, aparelho para gravar, pergunta dispensada), das 32 mais recentes |
| `~/.config/bigsound/voice-programs.json` | programas lembrados em **Voz** |
| `~/.local/share/bigsound/hrtf/<sha256>/` | modelos de cabeça montados de arquivos SOFA |
| `~/.local/state/wireplumber/bigsound-devices` | cópia que o WirePlumber guarda dos metadados `bigsound-devices`: `enabled` e o grafo de cada nó |
| `/usr/share/bigsound/profiles/` | perfis incluídos no pacote |
| `/usr/share/bigsound/hrir/` | respostas ao impulso da KU100 e da KEMAR |
