# Linha de comando

O comando `bigsound` conversa com o serviço do BigSound
(`bigsound-daemon`) pelo D-Bus da sessão. Tudo o que ele muda vale na hora e
aparece também na janela. `bigsound --help` e `bigsound <comando> --help`
mostram a ajuda em inglês.

## Processamento

| Comando | O que faz |
|---|---|
| `bigsound status` | Mostra se o processamento está ligado, o dispositivo processado, se o grafo dele já rodou, o limitador, o perfil e a escolha (automática ou sua). |
| `bigsound enable` | Liga o processamento: o dispositivo em uso toca pelo BigSound. |
| `bigsound disable` | Desliga o processamento: o dispositivo toca sem o BigSound. |
| `bigsound doctor` | Confere a instalação, os plugins e o dispositivo processado, sem mudar nada. Veja [Diagnóstico](diagnostico.md). |

## Controles

| Comando | O que faz |
|---|---|
| `bigsound list` | Lista os nomes de todos os controles, como `bigbass:mix`, e o atalho `depth`. |
| `bigsound show` | Lista todos os controles com o valor atual. |
| `bigsound get <nome>` | Mostra o valor de um controle. |
| `bigsound set <nome> <valor>` | Muda um controle; o valor é um número. Um valor fora da faixa é recusado. |
| `bigsound head-model` | Mostra o modelo de cabeça da HRTF em uso. |
| `bigsound head-model <modelo>` | Toca outro modelo: `"Neumann KU100"`, `KEMAR` ou `sofa:` seguido do SHA-256 de um arquivo SOFA já carregado na janela. O som pausa por um instante. |

```sh
bigsound set bigloud:amount 0.5
bigsound set depth 1
bigsound set bigeq:1k 3
bigsound head-model KEMAR
```

`depth` vai de 0 a 3 (Desligado, Suave, Natural, Intensa), e as faixas do
equalizador (`bigeq:low`, `300`, `1k`, `3k`, `6k`, `high`) vão de −12 a
12 dB. [Perfis e presets](perfis-e-presets.md#profundidade) explica cada
valor de `depth`.

## Perfis e presets

| Comando | O que faz |
|---|---|
| `bigsound profile list` | Lista o nome de todos os perfis e presets. |
| `bigsound profile show <nome>` | Mostra o JSON de um perfil. |
| `bigsound profile apply <nome>` | Toca um perfil no dispositivo em uso, como escolha sua. |
| `bigsound profile auto` | Volta o dispositivo em uso ao Automático. |
| `bigsound profile active` | Mostra o perfil aplicado por último. |
| `bigsound profile save <nome>` | Guarda os controles atuais como preset. |
| `bigsound profile rename <antigo> <novo>` | Renomeia um preset. |
| `bigsound profile import <arquivo>` | Adiciona o preset que um arquivo contém e mostra o nome que ele recebeu. |
| `bigsound profile delete <nome>` | Apaga um preset. Os perfis incluídos não se apagam. |

## Dispositivos

`<saída>` é o `node.name` da saída, como `bigsound status` o mostra entre
colchetes.

| Comando | O que faz |
|---|---|
| `bigsound device headphone <saída>` | O Automático passa a tratar a saída como fone. |
| `bigsound device unset <saída>` | O Automático volta a tratar a saída pelo que ela declara. |
| `bigsound device dismiss <saída>` | Para de perguntar se a saída é um fone. |

## Destacar a voz

| Comando | O que faz |
|---|---|
| `bigsound voice status` | Mostra o filtro, os sons que tocam, com o número de cada um, e os programas lembrados. |
| `bigsound voice on <número>` | Limpa a voz de um som enquanto ele toca. |
| `bigsound voice off <número>` | Para de limpar aquele som. |
| `bigsound voice remember <programa>` | Limpa todos os sons de um programa daqui em diante. |
| `bigsound voice forget <programa>` | Esquece o programa. |
| `bigsound voice set <ajuste> <valor>` | Muda um ajuste do filtro: `model dfn3\|dpdfnet`, `intensity 0..100` ou `channels stereo\|mono`. |

[Destacar a voz](destacar-a-voz.md) explica o filtro.

## Código de saída

| Código | Quando |
|---|---|
| 0 | O comando fez o que pediu, ou `bigsound doctor` não achou problema. |
| 1 | O serviço não respondeu ou recusou o pedido (a mensagem diz o motivo), ou `bigsound doctor` achou um problema. |
| 2 | O comando foi digitado errado: comando desconhecido, argumento faltando ou um valor que não é número. A mensagem mostra o uso certo. |
