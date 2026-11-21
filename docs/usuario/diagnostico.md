# Diagnóstico

Quando o som não parece processado, ou a janela não mostra os controles,
estes passos dizem onde está o problema.

## A janela não lê as configurações

Se a janela não consegue ler as configurações do BigSound ou o servidor de
som, ela mostra **Não deu para ler as configurações do BigSound** no lugar
dos controles, com o motivo e o botão **Tentar de novo**. Os controles
voltam sozinhos quando o servidor de som volta.

## Não sai som

O primeiro cartão de **Ouvir** diz por que não há som quando o
computador vê o motivo: nenhum dispositivo de som, uma placa desligada, nada
conectado onde a saída toca, a saída no mudo ou em 0 %, ou o único
programa que toca no mudo. Cada motivo vem com o botão que resolve, e a
[janela](janela.md#ouvir) lista todos. Sem nenhum desses motivos, a linha
não aparece, e com nada tocando o medidor diz **Nada tocando**.

Para saber se o som chega até você, use **Testar o som**, no primeiro
cartão de Ouvir ou na faixa da saída em uso em Saídas de som: ele toca um som
curto, em volume moderado, e pergunta **Você ouviu o som?**. Se você
responde **Não** e o computador não vê motivo nenhum, ele está mesmo
tocando: confira a TV, a caixa ou o fone, se estão ligados e com o volume
aberto, ou use **Tentar outro dispositivo**, que abre Trocar.

## Sem som numa saída ou entrada

Uma placa faz um trabalho de cada vez, o perfil, e o perfil decide quais
saídas e entradas ela oferece. Quando o perfil é o motivo de não haver som,
Saídas de som e Microfones mostram a placa em **Placas a conferir**, com a causa e um
botão: **Ligar** numa placa desligada, ou **Usar** seguido do perfil que
resolve, dito pelo uso ("Usar Alto-falantes e microfone"):

| A janela diz | O que acontece |
|---|---|
| Esta saída de som está desligada. / Esta entrada de som está desligada. | o perfil não dá saída nem entrada |
| Agora ela só grava, então não toca som. / Agora ela só toca, então não grava som. | o perfil dá só a outra direção |
| Está no modo de conversa, então o som fica mais simples. | um Bluetooth no perfil de chamada (HSP/HFP), visto de Saídas de som |
| Nada está conectado onde ela toca agora. | a placa diz que nada está ligado para o perfil, como um HDMI sem tela |

**Ligar** e **Usar** escolhem, entre os outros perfis da placa que estão
disponíveis e dão som naquela direção, o que a própria placa põe em
primeiro (a maior prioridade); entre dois com a mesma prioridade, o de
menor número. No Bluetooth em conversa, a linha aparece só quando a placa
põe um perfil acima do de conversa, e **Usar** desliga o microfone dos
fones.

Um fone Bluetooth que toca música em alta fidelidade (A2DP) fica com o
microfone desligado. Ele não aparece em Placas a conferir: Microfones o mostra
em **Gravar de**, embaixo das entradas, como "Microfone do …" com a linha
"Desligado para a música tocar melhor" e o botão **Usar este microfone**,
que põe o fone no perfil de conversa.

A troca é a mesma do modo de um cartão em Dispositivos: vale na hora e volta por
lá. A linha some só quando o PipeWire mostra o perfil novo. Uma placa
desligada que não tem perfil disponível com som, como a de vídeo sem tela
ligada, não aparece: não há o que oferecer.

## O que está sendo processado

`bigsound status` mostra o estado atual:

```text
processing: on
device: Áudio interno Estéreo analógico [alsa_output.pci-0000_00_1f.3.analog-stereo]
graph: live
limiter: on, ceiling 0.0 dB
profile: Headphones
choice: automatic
```

- `processing` diz se o processamento está ligado.
- `device` é o dispositivo processado, com o `node.name` entre colchetes.
  `device: none` quer dizer que a saída padrão não é uma placa de som nem um
  Bluetooth, como um filtro ou uma saída de rede; o BigSound não processa
  essas saídas.
- `graph: live` diz que o grafo do dispositivo já rodou. Um grafo só
  informa os seus controles depois de tocar algo, então antes do primeiro
  som aparece `not seen running yet`.
- `graph: kept out` diz que um plugin marcado como falho tira o grafo do
  dispositivo, e qual (veja [Um módulo falhou](#um-módulo-falhou)).
- `limiter` traz o teto, e diz quando ele está mantido para o Bluetooth.
- `profile` termina em `(adjusted)` quando algum controle difere do perfil.
- Com o interruptor do microfone ligado, uma linha `microphone` por
  microfone ALSA diz o que ele grava: `filtered, noise model dfn3`,
  `no filters (original)`, ou `no filters:` com o plugin marcado que tira
  os filtros. Um microfone que escolheu o VoxLock e toca o DFN3 no lugar
  termina em `in place of voxlock:` com o motivo: o pacote
  `voxlock-native` não está instalado, ou não há voz gravada.

## Um módulo falhou

Se um módulo falha (um erro interno capturado dentro do plugin), ele deixa o
som passar sem processamento, e o plugin fica marcado: nenhum dispositivo
carrega um grafo com ele até você tentar de novo. A saída em uso toca sem o
processamento do BigSound (no Bluetooth, só com o limitador), e um
microfone grava sem os filtros. `bigsound status` mostra `graph: kept out`
ou a linha `microphone` com o plugin, e a janela mostra **Módulo falhou**
numa faixa que diz qual módulo, com **Tentar de novo**.

Com a janela fechada, a área de trabalho mostra a notificação
**Ouvir**: "Um módulo falhou em um dispositivo: o som dele toca
sem parte do processamento." Ela vem uma vez por módulo que falha e não se
repete enquanto a falha continua. Um clique nela abre a janela, e o botão
**Tentar de novo** apaga as marcas como o da janela. Ela fica enquanto a
marca fica, e some quando você tenta de novo ou a fecha. Com a janela
aberta não há notificação: a própria janela mostra a falha. Quem a manda é
`bigsound notify-faults`, que a unidade `bigsound-faults.path` inicia quando
aparece um arquivo de falha e que termina quando não há falha nem
notificação; `systemctl --user status bigsound-faults.path` mostra se ela
está ligada.

Para carregar o grafo de novo, use **Tentar de novo**, ou no terminal:

```sh
bigsound reset-faults
```

Se o plugin falhar outra vez, ele é marcado de novo. Se a falha volta,
relate o problema com a saída de `bigsound doctor`.

## Conferir a instalação

`bigsound doctor` confere, sem mudar nada:

- se o script e a configuração do WirePlumber estão instalados, e se uma
  cópia antiga em `~/.config` ou `~/.local/share` não os encobre (sem
  `HOME`, ele avisa que não pôde olhar essas pastas);
- se os plugins carregam do caminho que o grafo usa, e se estão no caminho
  LADSPA do PipeWire e do WirePlumber;
- se o WirePlumber carregou a configuração do BigSound; sem ela nenhum
  dispositivo é processado, e o doutor sugere
  `systemctl --user restart wireplumber.service`;
- se o PipeWire e o WirePlumber carregam plugins LADSPA num grafo: sem o
  arquivo `filter-graph/libspa-filter-graph-plugin-ladspa.so` na pasta de
  plugins SPA que cada um usa (`/usr/lib/spa-0.2` no BigLinux e no Arch),
  nenhum dispositivo é processado, e o doutor pede para instalar o pacote
  `pipewire-audio`;
- se o grafo do dispositivo em uso rodou com os controles do perfil, ou
  quais controles ficaram diferentes, e se o dispositivo toca sem o grafo;
- se algum módulo falhou, e de quais controles;
- com o processamento ligado, cada dispositivo processado (as saídas ALSA e
  Bluetooth), numa linha.

A linha de um dispositivo que toca diz o formato em que ele foi aberto, as
falhas de som (*dropouts*: ciclos que o PipeWire não completou a tempo,
ouvidos como cortes) desde que ele começou a tocar e a carga do processamento
de áudio (*DSP load*: quanto do tempo de cada ciclo o grafo usou):

```text
ok       device Áudio interno Estéreo analógico [alsa_output.pci-0000_00_1f.3.analog-stereo]: S32LE, 2 channels, 48000 Hz; 24 dropouts since it started, none during the check; DSP load 3 %
```

Para medir, o doutor roda `pw-top --batch-mode --iterations 5`, que leva
uns 2 segundos, e só quando algum dispositivo processado toca. Falhas antigas
não são um problema: começar a tocar, trocar a taxa de amostragem ou um
momento de máquina ocupada já passado deixam algumas. A linha vira `problem`
quando a contagem cresce durante a medida, porque cada falha a mais é um
corte no som agora. Um dispositivo parado aparece como `asleep, nothing to
measure`.

As duas primeiras linhas não são conferências: dizem as versões e o
sistema, para quem for ajudar.

```text
version  BigSound 0.7.3, PipeWire 1.6.10, WirePlumber 0.5.18
system   BigLinux, Linux 7.2.15-2-big, desktop KDE
```

`system` traz o `PRETTY_NAME` de `/etc/os-release`, a versão do kernel e
a variável `XDG_CURRENT_DESKTOP`. Depois delas, cada linha começa com `ok`
ou `problem`. O comando termina com código 1 quando encontra um problema; a
[referência da linha de comando](linha-de-comando.md#código-de-saída)
lista os códigos.

## Relatar um problema

Abra uma issue em <https://github.com/big-comm/bigsound/issues> com o modelo
do dispositivo de som e a saída destes dois comandos. A de `bigsound doctor`
já traz as versões, o sistema e os nomes dos seus dispositivos de som, e
nada mais da sua máquina.

```sh
bigsound doctor
journalctl --user -u bigsound-sync -u bigsound-faults -n 50
```

Sem terminal, **Relatório de diagnóstico…** no menu principal da janela
roda `bigsound doctor --json`, as mesmas conferências num objeto que a
janela lê (veja [O relatório em
JSON](linha-de-comando.md#o-relatório-em-json)). Enquanto ele confere, uns 2
segundos e até uns 11, a janela continua respondendo. O diálogo mostra em
cima **Tudo certo com o som** ou quantos pontos há para conferir ("2
pontos para conferir") e, embaixo, cada ponto numa frase em português.
Quando a janela tem como resolver, a frase vem com um botão:

| Conferência | O botão |
|---|---|
| `daemon.fault`, `daemon.failed-modules`, e `device.graph` com o grafo `missing` ou `mismatched` | **Recarregar** desliga e liga o processamento, que carrega os grafos de novo |
| `wireplumber.configuration`, e `device.graph` com o grafo `unexpected` | **Reiniciar o WirePlumber** |
| `device.fault` e `microphone.capturing` | **Tentar de novo** apaga as marcas dos plugins que falharam, e os grafos carregam de novo |

Depois do botão a janela confere de novo; **Conferir de novo** também roda
a conferência outra vez. O WirePlumber leva um instante para voltar
depois de reiniciado, e uma conferência feita antes disso ainda mostra o
problema. Uma conferência que a janela não conhece aparece com a linha do
doutor, em inglês.

O relatório em texto, igual ao de `bigsound doctor`, fica em **Ver detalhes
técnicos**, e **Copiar** o leva para a área de transferência. Os dois
mostram a sua pasta pessoal como `~`, então o texto pode ser colado numa
issue sem o seu nome de usuário. Se o doutor não roda, ou termina de outro
jeito, o diálogo diz por quê e abre os detalhes. Fechar o diálogo antes do
fim interrompe a conferência.

Em **Mais verificações**, **Algo soa errado** lista sintomas com as
palavras de quem os sente ("Não ouço som nenhum", "Meu microfone não
funciona"). Abrir um mostra o que fazer e leva à página da janela que
resolve; três deles dizem o que vale para este computador agora: se há
saída e se ela está no mudo ou em 0 %, se há microfone e se ele está no
mudo ou em 0 %, e se o nível do microfone está longe do nível da placa.
Quando há um botão, como **Tirar do mudo**, a resposta muda assim que o
servidor de som muda. A página lê o que a janela já lê do PipeWire e só
enquanto está aberta.

**Quando o som falha** observa o som por cinco segundos. Se a saída em uso
é uma placa de som e atrasou, ele oferece **Dar mais folga a este
dispositivo** (`api.alsa.headroom = 1024`); se nada atrasou mas o chip de som
pode desligar quando fica em silêncio, oferece **Manter este dispositivo
acordado** (`session.suspend-timeout-seconds = 0`). Depois de perguntar, o
BigSound escreve a regra num arquivo só dela,
`~/.config/wireplumber/wireplumber.conf.d/51-bigsound-headroom-<nó>.conf`
ou `52-bigsound-awake-<nó>.conf`, e reinicia o WirePlumber, o que cala o
som por um instante. **Desfazer**, ou **Remover** em **Regras que o
BigSound escreveu** no resumo do relatório, apaga o arquivo e reinicia de
novo. Um arquivo desses editado à mão deixa de ser do BigSound: ele não o
muda nem o lista.
