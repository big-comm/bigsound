# Diagnóstico

Quando o som não parece processado, ou a janela não mostra os controles,
estes passos dizem onde está o problema.

## O serviço não responde

Se o serviço do BigSound (`bigsound-daemon`) não responde, a janela mostra
**Serviço do BigSound indisponível** no lugar dos controles, com o comando
que o inicia:

```sh
systemctl --user start bigsound-daemon.service
```

Os controles voltam sozinhos assim que o serviço responde. Se ele não sobe,
o log diz por quê:

```sh
systemctl --user status bigsound-daemon.service
journalctl --user -u bigsound-daemon -n 50
```

## Sem som numa saída ou entrada

Uma placa faz um trabalho de cada vez, o perfil, e o perfil decide quais
saídas e entradas ela oferece. Quando o perfil é o motivo de não haver som,
Saída e Entrada mostram a placa em **Placas a conferir**, com a causa e o
botão **Usar** seguido do perfil que resolve:

| A janela diz | O que acontece |
|---|---|
| A placa está desligada, no perfil … | o perfil não dá saída nem entrada |
| O perfil … só grava, ou só toca | o perfil dá só a outra direção |
| Toca em alta qualidade sem o microfone | um Bluetooth em alta fidelidade (A2DP), visto da Entrada |
| O perfil de chamada … toca em qualidade baixa | um Bluetooth no perfil de chamada (HSP/HFP), visto da Saída |
| O perfil … está indisponível | a placa diz que nada está ligado para o perfil, como um HDMI sem tela |

**Usar** escolhe, entre os outros perfis da placa que estão disponíveis e
dão som naquela direção, o que a própria placa põe em primeiro (a maior
prioridade); entre dois com a mesma prioridade, o de menor número. No
Bluetooth em chamada, a linha aparece só quando a placa põe um perfil acima
do de chamada, e **Usar** desliga o microfone dos fones.

A troca é a mesma do seletor de Placas e perfis: vale na hora e volta por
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
- `limiter` traz o teto, e diz quando ele está mantido para o Bluetooth.
- `profile` termina em `(adjusted)` quando algum controle difere do perfil.

## Um módulo falhou

Se um módulo falha (um erro interno capturado dentro do plugin), ele deixa o
som passar sem processamento até o grafo carregar de novo. `bigsound status`
mostra uma linha `fault:` com o módulo, e a janela mostra **Sem
processamento** com **Recarregar**.

Para carregar o grafo de novo, use **Recarregar**, ou desligue e ligue o
processamento:

```sh
bigsound disable
bigsound enable
```

Se a falha volta, relate o problema com a saída de `bigsound doctor`.

## Conferir a instalação

`bigsound doctor` confere, sem mudar nada:

- se o script e a configuração do WirePlumber estão instalados, e se uma
  cópia antiga em `~/.config` ou `~/.local/share` não os encobre (sem
  `HOME`, ele avisa que não pôde olhar essas pastas);
- se os plugins carregam do caminho que o grafo usa, e se estão no caminho
  LADSPA do PipeWire e do WirePlumber;
- se o PipeWire aceitou a última mudança do serviço;
- se o WirePlumber carregou a configuração do BigSound; sem ela nenhum
  dispositivo é processado, e o doutor sugere
  `systemctl --user restart wireplumber.service`;
- se o grafo do dispositivo em uso rodou com os controles do perfil, ou
  quais controles ficaram diferentes, e se o dispositivo toca sem o grafo;
- se algum módulo falhou, e de quais controles.

Cada linha começa com `ok` ou `problem`. O comando termina com código 1
quando encontra um problema; a [referência da linha de
comando](linha-de-comando.md#código-de-saída) lista os códigos.

## Relatar um problema

Abra uma issue em <https://github.com/big-comm/bigsound/issues> com o modelo
do dispositivo de som e a saída destes dois comandos:

```sh
bigsound doctor
journalctl --user -u bigsound-daemon -n 50
```
