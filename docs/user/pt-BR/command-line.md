# Linha de comando

O comando `bigsound` faz o trabalho sozinho: lê e grava os arquivos em
`~/.config/bigsound` e escreve, pelo PipeWire, os metadados
`bigsound-devices` que o script do WirePlumber aplica nas saídas. Ele
precisa do PipeWire e do WirePlumber com a configuração do BigSound, e não
de um serviço do BigSound; `bigsound voice set` chama também o
`biglinux-microphone-cli` do filtro de microfone, que guarda os ajustes
do filtro. Tudo o que ele muda vale
na hora e aparece também na janela. `bigsound --help` e
`bigsound <comando> --help` mostram a ajuda em inglês.

Um comando que muda algo espera a vez dos outros programas que mudam os
mesmos arquivos (a janela, outro `bigsound`), no máximo 5 segundos, e só
termina depois que o WirePlumber recebeu a mudança. Se o WirePlumber não
roda a configuração do BigSound, o comando recusa e não muda nada. O
dispositivo em uso é a saída padrão, como o script do WirePlumber a informa;
sem uma placa ou um Bluetooth em uso, os comandos que mudam os controles ou
o perfil recusam.

## Processamento

| Comando | O que faz |
|---|---|
| `bigsound status` | Mostra se o processamento está ligado, o dispositivo processado, se o grafo dele já rodou, o limitador, os microfones, o filtro de voz, o perfil e a escolha (automática ou sua). |
| `bigsound enable` | Liga o processamento: o dispositivo em uso toca pelo BigSound. |
| `bigsound disable` | Desliga o processamento: o dispositivo toca sem o BigSound. |
| `bigsound doctor` | Confere a instalação, os plugins e os dispositivos processados, sem mudar nada: mede as falhas de som e a carga de cada dispositivo que toca, e começa com as versões do BigSound, do PipeWire e do WirePlumber e o sistema. A saída inteira serve de relatório para pedir ajuda: os caminhos dentro da sua pasta pessoal aparecem a partir de `~`, e os endereços de rede e Bluetooth, os números de série, o nome do computador, o seu login e o seu nome saem, com uma marca no lugar. Leva uns 2 segundos quando algum dispositivo toca. Veja [Diagnóstico](troubleshooting.md). |
| `bigsound doctor --json` | As mesmas conferências num objeto JSON, para um programa ler (veja [O relatório em JSON](#o-relatório-em-json)). |
| `bigsound reset-faults` | Carrega de novo os plugins que falharam. Um plugin que falha fica marcado, e nenhum dispositivo carrega um grafo com ele até este comando: uma saída toca em Som original, um microfone fica sem filtro. O comando apaga as marcas e mostra o nome de cada plugin que volta. Se o plugin falhar de novo, ele é marcado de novo. |
| `bigsound sync` | Publica de novo para o WirePlumber os ajustes que os arquivos guardam e liga ou desliga o filtro do **Voz** conforme os programas lembrados. A unidade `bigsound-sync.service` roda este comando a cada início do WirePlumber, no login e depois de um reinício; ele espera até 10 segundos o WirePlumber criar os metadados do BigSound. Quando não consegue publicar os ajustes dos microfones, ele avisa e sai com código 1, depois de publicar o resto. |

## Controles

| Comando | O que faz |
|---|---|
| `bigsound list` | Lista os nomes de todos os controles, como `bigbass:mix`, e o atalho `depth`. |
| `bigsound show` | Lista todos os controles com o valor atual. |
| `bigsound get <nome>` | Mostra o valor de um controle. |
| `bigsound set <nome> <valor>` | Muda um controle; o valor é um número. Um valor fora da faixa é recusado. |
| `bigsound head-model` | Mostra o modelo de cabeça da HRTF em uso. |
| `bigsound head-model <modelo>` | Toca outro modelo: `"Neumann KU100"`, `KEMAR` ou `sofa:` seguido do SHA-256 de um arquivo SOFA já carregado. Um modelo guardado por uma versão antiga, sem os conjuntos de todos os ângulos, ganha esses conjuntos antes de tocar. O som pausa por um instante. |
| `bigsound head-model load <arquivo.sofa>` | Guarda um arquivo SOFA (até 64 MiB), monta os conjuntos dele num processo à parte e confinado e o toca no dispositivo em uso; mostra o modelo, `sofa:` seguido do SHA-256. Um arquivo que não serve é recusado e nada dele fica guardado. Veja [Medições da sua cabeça](profiles.md#medições-da-sua-cabeça-sofa). |

```sh
bigsound set bigloud:amount 0.5
bigsound set depth 1
bigsound set bigeq:1k 3
bigsound head-model KEMAR
```

`depth` vai de 0 a 3 (Desligado, Suave, Natural, Intensa), e as faixas do
equalizador (`bigeq:low`, `300`, `1k`, `3k`, `6k`, `high`) vão de −12 a
12 dB. [Perfis](profiles.md#profundidade) explica cada
valor de `depth`.

A espacialização (HRTF) tem quatro controles:

| Controle | Valores | O que faz |
|---|---|---|
| `bighrtf:mode` | 0 a 3 | A voz da HRTF: 0 desligada, 1 natural (centro neutro, a profundidade Suave), 2 intensa (timbre de referência para fones, a profundidade Intensa), 3 separada (esse timbre no centro, cada lado no seu lugar, a profundidade Natural). |
| `bighrtf:amount` | 0 a 1 (padrão 0,5) | Quanto da HRTF toca junto com o som sem ela: 0 só o som direto, 1 só a HRTF. |
| `bighrtf:azimuth` | 15 a 90 (padrão 47) | O ângulo das caixas virtuais para cada lado da frente, em graus: 15, 20, 25, 30, 35, 40, 45, 47, 50 e de 5 em 5 até 90. |
| `bighrtf:elevation` | −15 a 30 (padrão 0) | A altura das caixas virtuais acima do horizonte, em graus: −15, 0, 15 ou 30. |

Ângulo e altura vão para o ponto mais próximo da lista (no meio entre dois,
o menor): `bigsound set bighrtf:azimuth 46` toca 45°, e `bigsound get`
mostra 45. Mudar o ângulo ou a altura carrega o grafo de novo, e o som pausa
por um instante, como ao trocar o modelo de cabeça. `depth 1` (Suave) põe
a voz natural a 30°, `depth 2` (Natural) a voz separada a 47° e `depth 3`
(Intensa) a voz intensa a 47°; os três mantêm a altura e, se a quantidade
estava em 0, a põem em 0,5 (50 %).

```sh
bigsound set bighrtf:amount 0.5
bigsound set bighrtf:azimuth 60
bigsound set bighrtf:elevation 15
```

## Perfis

| Comando | O que faz |
|---|---|
| `bigsound profile list` | Lista o nome de todos os perfis, os incluídos e os seus. |
| `bigsound profile show <nome>` | Mostra o JSON de um perfil. |
| `bigsound profile apply <nome>` | Toca um perfil no dispositivo em uso, como escolha sua. `original` é o Som original, sem a cadeia do BigSound (veja [Som original](profiles.md#som-original)). |
| `bigsound profile auto` | Volta o dispositivo em uso ao Automático. |
| `bigsound profile active` | Mostra o perfil que o dispositivo em uso toca. |
| `bigsound profile save <nome>` | Guarda os ajustes em uso como um perfil seu, sem escolhê-lo para o dispositivo: o perfil escolhido continua o mesmo até `bigsound profile apply <nome>`. Na janela, salvar também aplica. Um perfil seu de mesmo nome é substituído. |
| `bigsound profile rename <antigo> <novo>` | Renomeia um perfil seu. |
| `bigsound profile import <arquivo>` | Adiciona o perfil que um arquivo contém e mostra o nome que ele recebeu. Um perfil que leva um arquivo SOFA que ainda não está neste computador guarda o arquivo e monta os conjuntos dele; um que só cita um arquivo SOFA que não está aqui é recusado. |
| `bigsound profile export <nome> <arquivo>` | Grava um perfil num arquivo, com o arquivo SOFA do modelo de cabeça, para `profile import` neste ou em outro computador. |
| `bigsound profile export --current [--name <nome>] <arquivo>` | Grava os ajustes em uso, sem precisar salvá-los antes como perfil. No arquivo, o perfil se chama `<nome>`, ou `Current settings` sem `--name`; a janela usa "Configurações atuais". |
| `bigsound profile delete <nome>` | Exclui um perfil seu. Os perfis incluídos não se excluem. |

`profile export` só cria um arquivo novo: se o arquivo já existe, mesmo como
link simbólico, ele recusa e não muda nada. Com `--force` ele substitui o
arquivo de uma vez só, então uma falha deixa o antigo inteiro. O arquivo
novo pode ser lido por todos (permissão 0644 menos a `umask`), como qualquer
documento: um perfil não guarda nada secreto.

```sh
bigsound profile export Rock ~/rock.bigsound.json
bigsound profile export --current --name "Meu som" ~/meu-som.bigsound.json --force
```

## Dispositivos

`<saída>` é o `node.name` da saída, como `bigsound status` o mostra entre
colchetes.

| Comando | O que faz |
|---|---|
| `bigsound device headphone <saída>` | O Automático passa a tratar a saída como fone. |
| `bigsound device recording <saída>` | O Automático passa a tratar a saída como um aparelho para gravar ou transmitir, e toca nela o Som original, sem o BigSound. |
| `bigsound device unset <saída>` | O Automático volta a tratar a saída pelo que ela declara. |
| `bigsound device dismiss <saída>` | Para de perguntar o que a saída é: se um Bluetooth é fone, se uma saída USB é para gravar. |

## Tocar em mais de um lugar ao mesmo tempo

`<saída>` é o `node.name` da saída, como `bigsound status` o mostra entre
colchetes. Não há saída virtual: cada programa que segue a saída em uso
passa a tocar também nas outras, e cada saída mantém o próprio
processamento.

| Comando | O que faz |
|---|---|
| `bigsound outputs <saída> <saída>...` | Toca em duas a oito saídas ao mesmo tempo. A saída em uso toca sempre; se ela não está entre as nomeadas, toca junto. |
| `bigsound outputs single` | Volta a tocar só na saída em uso. |
| `bigsound outputs sync <ms>` | Acerta a sincronia, de −200 a 200 ms: um valor positivo atrasa as outras saídas em relação à saída em uso, um negativo atrasa a saída em uso. O ajuste fica guardado para a próxima vez. |
| `bigsound outputs show` | Mostra onde o som toca e o acerto da sincronia. |

Cada saída espera a mais lenta: o WirePlumber lê a latência que cada uma
informa e atrasa as mais rápidas pela diferença, até 0,5 s. Um programa que
você mandou para uma saída na página Programas continua só nela. Ligar o
modo carrega o atraso uma vez em cada saída, o que interrompe o som delas
por um instante; acertar a sincronia não interrompe.

## Correção do fone

`<saída>` é a chave da saída como `bigsound status` a mostra entre
colchetes; sem ela, vale a saída em uso. Uma saída que não está em uso
precisa ser uma que o BigSound já guardou.

| Comando | O que faz |
|---|---|
| `bigsound headphone-correction import <arquivo> [<saída>]` | Toca a correção do `ParametricEQ.txt` (formato Equalizer APO) que o autoeq.app gera para o modelo do fone. O perfil deixa de tocar a curva do próprio equalizador nesta saída. |
| `bigsound headphone-correction off [<saída>]` | Para de tocar a correção e a guarda. |
| `bigsound headphone-correction on [<saída>]` | Volta a tocar a correção guardada. |
| `bigsound headphone-correction remove [<saída>]` | Esquece a correção. |
| `bigsound headphone-correction show` | Mostra a correção da saída em uso e o ajuste à audição, se houver. |

O que o arquivo pode ter está em [A janela](window.md#saídas-de-som-e-microfones).
Um arquivo recusado sai com o código 1 e a linha que o recusou.

## Voz mais clara

Lembrar ou esquecer um programa liga ou desliga, no mesmo comando, o filtro
de voz: ele fica ligado enquanto algum programa é
lembrado ou algum som é escolhido na janela. Um som só, uma aba, se escolhe
na janela, e vale enquanto ela está aberta.

| Comando | O que faz |
|---|---|
| `bigsound voice status` | Mostra o filtro (rodando, iniciando, desligado e por quê, recusado por uma falha), os ajustes dele, os sons que tocam, com o número de cada um, e os programas lembrados. |
| `bigsound voice remember <programa>` | Limpa todos os sons de um programa daqui em diante; o WirePlumber carrega o filtro. |
| `bigsound voice forget <programa>` | Esquece o programa; o WirePlumber descarrega o filtro se nada mais o quer. |
| `bigsound voice set <ajuste> <valor>` | Muda um ajuste do filtro: `model dfn3\|dpdfnet`, `intensity 0..100` ou `channels stereo\|mono`. |

[Voz mais clara](clearer-voice.md) explica o filtro.

## Só a minha voz

Só a minha voz (`only-my-voice`) mantém só a voz gravada para ele e tira
as outras vozes; o filtro de ruído, quando ligado, roda antes dele. Ele vem
do pacote opcional `voxlock-native`, e quem o liga e grava a voz é o
`biglinux-microphone-cli`, o comando do filtro de microfone. O filtro dos
programas, acima, não tem essa opção.

| Comando | O que faz |
|---|---|
| `biglinux-microphone-cli voice-print show` | Diz, em JSON, se ele pode ser ligado: `installed` (o pacote), `realtime` com `cpu_seconds_per_minute` (segundos de CPU por minuto de som, medidos uma vez por versão do pacote; a primeira chamada leva alguns segundos) e `realtime_limit`, `voice` (há voz gravada) e `error` (por que a medida não rodou). |
| `biglinux-microphone-cli voice-print record <microfone>` | Grava a voz do microfone com aquele `node.name`, sem os filtros dele, até ter 6 s de voz ou passarem 20 s. Imprime uma linha JSON por passo: `preparing`, `listening` (`voice_seconds`, `wanted_seconds`, `elapsed_seconds`, `limit_seconds`, `too_quiet`), e no fim `saved` ou `failed` com `cause`. Um SIGTERM ou a entrada padrão fechada cancela. |
| `biglinux-microphone-cli voice-print delete` | Apaga a voz gravada; antes, Só a minha voz desliga em todos os microfones. |
| `biglinux-microphone-cli set only-my-voice on` | Liga para todo microfone sem ajustes próprios; `microphone set <chave> only-my-voice on`, para um só. |

Os códigos de saída próprios destes comandos:

| Código | Quando |
|---|---|
| 10 | `set only-my-voice on` sem o pacote `voxlock-native` (`voxlock-not-installed`). |
| 11 | `set only-my-voice on` num computador que não roda o VoxLock em tempo real (`voxlock-not-realtime`). |
| 12 | `set only-my-voice on` sem voz gravada (`voxlock-no-voice`). |
| 13 | `voice-print record` ouviu menos de 3 s de voz até o limite (`voice-too-short`); a voz anterior fica. |
| 14 | `voice-print record` foi cancelado (`cancelled`); a voz anterior fica. |

## O relatório em JSON

`bigsound doctor --json` faz as mesmas conferências e imprime, no fim, um
objeto só. Ele serve para um programa, como a janela, dizer cada resultado
com as próprias palavras; o código de saída é o mesmo do texto.

```json
{
  "bigsound": "0.7.3", "pipewire": "1.6.10", "wireplumber": "0.5.18",
  "system": "BigLinux", "kernel": "7.2.15-2-big", "desktop": "KDE",
  "problems": 1,
  "checks": [
    {"id": "files.drop-in", "status": "ok",
     "text": "WirePlumber drop-in: /home/ana/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf",
     "values": {"path": "/home/ana/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf", "shadowed": []}}
  ]
}
```

Uma versão ou um nome do sistema desconhecido vem como `null`. `status` é
`ok` ou `problem`, `text` é a linha do relatório em texto, sem o começo e
sem as remoções, e `values` traz o que a conferência leu, como leu: o
programa que mostra o objeto a alguém tira dele o que identifica a pessoa,
com as marcas na língua dela. Uma conferência pode aparecer mais de
uma vez, uma por programa ou dispositivo. Os identificadores não mudam
entre versões:

| `id` | O que confere | `values` |
|---|---|---|
| `files.home` | `HOME` aponta para uma pasta (só aparece como problema) | `variables`: as variáveis sem caminho absoluto |
| `files.drop-in`, `files.script`, `files.voice-script` | A configuração, os scripts (`files.script` uma vez por script) e o script de voz do WirePlumber estão instalados uma vez | `file`: o nome do arquivo, `path` (ou `null` se falta), `shadowed`: as cópias que ele encobre |
| `pipewire.dump` | `pw-dump` respondeu (só aparece como problema) | `error` |
| `plugins.load` | Os plugins carregam e se descrevem | `count`; num problema, `path`, `label` e `error` |
| `plugins.search-path` | O PipeWire e o WirePlumber acham os plugins no caminho LADSPA | `host`, `search_path`, `outside`: os plugins fora dele |
| `pipewire.ladspa-support` | O PipeWire e o WirePlumber carregam plugins LADSPA num grafo | `host`, `path` (ou `null`), `error` |
| `state.read` | O estado do BigSound foi lido: os arquivos e o PipeWire (só aparece como problema) | `error` |
| `daemon.fault` | Um módulo falhou (só aparece como problema) | `plugin` |
| `daemon.failed-modules` | Controles que não valem até o grafo carregar de novo (só aparece como problema) | `modules` |
| `wireplumber.configuration` | O WirePlumber carregou a configuração do BigSound | nada |
| `processing.state` | O processamento está desligado, ou ligado sem placa nem Bluetooth em uso | `enabled`, `device` (`null`) |
| `device.fault` | Um plugin marcado como falho tira o grafo do dispositivo em uso até `bigsound reset-faults` (só aparece como problema, no lugar de `device.graph`) | `device`, `plugin` |
| `microphone.capturing` | O que cada microfone ALSA grava enquanto o interruptor do microfone está ligado: problema quando um plugin marcado tira os filtros; sem Só a minha voz, que a pessoa ligou, o texto diz por quê | `microphone` (a chave `<node.name>::<Route>`), `graph` (`voice` ou `original`), `model` (ou `null`), `fault` (o plugin, ou `null`), `fallback` (`voxlock-plugin-missing`, `voxlock-voice-missing` ou `null`) |
| `microphone.in-use` | O microfone em uso pelo filtro de microfone, o modelo de ruído escolhido, o que roda e a latência estimada do processamento (nunca é problema) | `microphone` (o `node.name`, ou `null`), `description` (ou `null`), `chosen_model` (`dfn3` ou `dpdfnet`), `model` (o que roda, ou `null` com o filtro parado), `latency_ms` (ou `null`) |
| `microphone.echo-canceler` | O cancelamento de eco que o WirePlumber carrega para Remover eco: problema quando um plugin marcado o recusa ou o módulo não carregou | `loaded`, `reason` (`on`, `speakers`, `off`, `headphones`, `no-microphone`, `fault` ou `failed`), `fault` (o plugin, ou `null`) |
| `voice.filter` | O filtro de voz que o WirePlumber carrega: problema quando um plugin marcado o recusa ou o módulo não carregou | `loaded`, `reason` (`chosen`, `none`, `off`, `fault` ou `failed`), `fault` (o plugin, ou `null`) |
| `device.graph` | O grafo do dispositivo em uso, e o de outro dispositivo processado quando difere da sua entrada | `device`, `description`, `profile`, `adjusted` e `graph`, veja abaixo; com `mismatched` e `unjudged`, também `controls`; com `unjudged`, também `automatic` e `picked`; outro dispositivo traz só `device`, `graph`, `controls`, `automatic` e `picked` |
| `device.measurement` | O `pw-top` mediu (só aparece como problema) | `error` |
| `device.dropouts` | As falhas de som e a carga de cada dispositivo processado | `device`, `awake`, `format`, `dropouts`, `dropouts_during_check`, `load_percent` (os quatro últimos `null` sem medida) |

O `graph` de `device.graph` diz o que o dispositivo tem: `live` (o grafo
rodou com os controles do perfil), `mismatched` (o grafo tem controles
diferentes dos da entrada do dispositivo nos metadados `bigsound-devices`,
listados em `controls`, problema), `unjudged` (o grafo difere de uma
entrada escrita para o perfil `automatic`, que o Automático escolhia; o
WirePlumber só toca essa entrada enquanto o Automático escolhe o mesmo
perfil, e `picked` diz o que ele escolhe agora no dispositivo em uso, ou
vem `null` num outro dispositivo, então o grafo não é julgado), `not-run`
(ainda não tocou), `missing` (toca sem o grafo, problema), `unknown` (sem
`pw-dump`, problema), `original` (Som original, sem grafo por escolha), `limiter` (Som original num Bluetooth, só o
limitador) ou `unexpected` (Som original, mas um grafo informa controles,
problema).

## Código de saída

| Código | Quando |
|---|---|
| 0 | O comando fez o que pediu, ou `bigsound doctor` não achou problema. |
| 1 | O pedido foi recusado ou não pôde ser feito (a mensagem diz o motivo: sem PipeWire, sem a configuração do BigSound no WirePlumber, outro programa mudando os arquivos por mais de 5 segundos, um arquivo de uma versão mais nova do BigSound, um arquivo SOFA que não serve, ou, em `bigsound voice set`, o comando do aplicativo de microfone falhando), o arquivo de `profile export` já existe, `bigsound sync` não conseguiu publicar os ajustes dos microfones, ou `bigsound doctor` achou um problema. |
| 2 | O comando foi digitado errado: comando desconhecido, argumento faltando, um valor que não é número, ou `profile export` sem nome e sem `--current` (ou com os dois, ou com `--name` sem `--current`). A mensagem mostra o uso certo. |

Dois comandos são internos e não aparecem na ajuda. `bigsound notify-faults`
avisa o desktop de plugins que falharam: o `bigsound-faults.path` o inicia,
e ele sai quando nenhuma falha resta. `bigsound build-head-model
<arquivo.sofa> <pasta>` é o processo filho que monta os conjuntos de um
modelo de cabeça, iniciado pela janela e por `head-model load`. Ele sai com
0, com 2 para um arquivo que recusa e com 1 quando não consegue se confinar
ou gravar.
