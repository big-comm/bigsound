# Perfis

Um perfil é o conjunto de ajustes que o BigSound aplica a um dispositivo:
grave, clareza, largura, profundidade, equalizador, volume e proteção. Este
guia explica como o BigSound escolhe o perfil, o que cada escolha faz e onde
ficam os arquivos.

## Trocar de dispositivo

O BigSound processa a saída padrão do sistema, a que você escolhe no menu de
som. Trocar de dispositivo ali troca o dispositivo processado. Conectar ou
desconectar um dispositivo segue a política do sistema (WirePlumber).

Cada troca aplica o perfil do tipo de dispositivo, ou o perfil que você
escolheu para aquele dispositivo. Os outros dispositivos também carregam a
cadeia, cada um com o seu perfil, para o caso de um aplicativo tocar direto
neles.

Saídas virtuais (filtros, loopbacks, rede) não são processadas. Se uma delas
for a saída padrão, a janela e `bigsound status` dizem isso.

## Bluetooth

Num dispositivo Bluetooth o limitador fica sempre ligado, com teto de no
máximo −1,5 dB: os codecs (SBC, aptX, AAC) distorcem um sinal mais alto. Se
o perfil pede mais, como Headphones com 0 dB ou Studio Reference com o
limitador desligado, a janela e `bigsound status` mostram o teto mantido.

O processamento não recupera o que o codec do Bluetooth descartou.

## Os perfis

| Otimizado para | `base` | Perfil |
|---|---|---|
| Alto-falantes do notebook | `notebook` | Laptop Speaker |
| Fones de ouvido | `fones` | Headphones |
| Caixa Bluetooth | `bluetooth` | Bluetooth |
| TV ou monitor | `tv` | HDMI / TV |
| Caixas de som, e o que nenhum outro reconhece | `caixas` | BigSound |
| Som original (sem melhorias) | `original` | original |

A coluna Perfil traz os nomes que a linha de comando usa; a janela mostra a
coluna Otimizado para.

Studio Reference (`base` `neutro`) continua disponível na linha de comando
(`bigsound profile apply "Studio Reference"`) e como base de perfis seus, mas
não aparece mais entre as opções da janela. Ele deixa todos os módulos
neutros, com a espacialização e o limitador desligados, dentro da cadeia:
o som sai igual, atrasado em 3,7 ms (176 amostras a 48 kHz). Um dispositivo
que você já tinha deixado em Studio Reference continua nele.

## Som original

**Som original (sem melhorias)**, o perfil `original`, tira a cadeia do
BigSound do dispositivo: nada é somado ao som e nada o atrasa. O que o
programa toca chega à placa amostra por amostra, só com o volume do
sistema. Num dispositivo Bluetooth fica só o limitador, com o teto em
−1,5 dB, que os codecs pedem (veja [Bluetooth](#bluetooth)); ele atrasa o
som em 1,6 ms.

```sh
bigsound profile apply original
```

Como num dispositivo em Som original não há o que ajustar, os controles, o
modelo de cabeça e `bigsound profile save` recusam o pedido até você
escolher outra opção. Entrar ou sair do Som original carrega a cadeia do
dispositivo de novo, uma vez: o som para por cerca de um décimo de segundo.
Mudar o ângulo das caixas de outro dispositivo não mexe num dispositivo em
Som original.

Em **Automático**, uma placa no modo pro-audio (o modo das interfaces
de áudio, em Dispositivos) toca em Som original. Uma saída USB que não se
declara fone nem caixa, e que nenhum perfil reconhece, como uma interface de
áudio ou um microfone USB com saída de fone, continua processada, e a
janela pergunta uma vez: **Você usa este dispositivo para gravar ou
transmitir?** A resposta fica lembrada para a saída. Na linha de comando,
`bigsound device recording <saída>` responde que sim, e o Automático passa
a escolher Som original para ela; `bigsound device dismiss <saída>` para de
perguntar.

Em **Automático**, o padrão, cada dispositivo toca o perfil do seu tipo.
Escolher um perfil, na janela ou com `bigsound profile apply`, vale para
aquele dispositivo e fica lembrado até você voltar ao Automático
(`bigsound profile auto`).

Uma saída Bluetooth que não se declara fone é tomada por caixa. Se for um
fone, responda **Parece um fone?** na janela, ou rode
`bigsound device headphone <saída>`: o Automático passa a escolher
Headphones para ela.

**Voltar ao padrão** reaplica o perfil em uso inteiro, inclusive os controles
avançados, e mantém o modo (Automático ou a sua escolha). Ele aparece quando
algum controle difere do perfil.

## Profundidade

A profundidade (`depth`) tem quatro valores:

| `depth` | Na janela | O que faz |
|---|---|---|
| 0 | Desligado | nenhuma espacialização |
| 1 | Suave | HRTF: duas caixas virtuais à frente, com o centro neutro |
| 2 | Natural | HRTF: o timbre de referência para fones no centro, cada lado no seu lugar |
| 3 | Intensa | HRTF: o timbre de referência para fones no centro e nos lados |

Os perfis de dispositivo começam em Natural; Studio Reference, em Desligado.
Trocar entre os modos de HRTF pausa o som por um instante, enquanto o BigSound
carrega as respostas ao impulso do novo modo.

Suave, Natural e Intensa são atalhos: Suave põe as caixas a 30° para cada
lado, Natural e Intensa a 47°. Os três mantêm a altura e, se a quantidade
estava em 0, a põem em 50 %. Desligado desliga a HRTF sem mexer na
quantidade, na abertura nem na altura. Toda profundidade desliga o
crossfeed, que só a linha de comando liga; com a HRTF desligada, a janela
o mostra como Suave.

Na Intensa, um som só de um lado vaza para o outro ouvido nos graves e
médios, às vezes mais alto do que no próprio lado. A Natural tem o mesmo
timbre no centro e deixa cada lado vazar só o quanto vazaria de duas caixas
de verdade.

Com Suave, Natural ou Intensa, três controles ajustam a HRTF:

- **Quantidade** (em Configurações avançadas, no grupo Profundidade), de 0 a
  100 %: mistura o som direto com o das caixas virtuais. Em 100 % só as
  caixas tocam e o som sai mais de dentro da cabeça; abaixo disso o som
  direto volta aos poucos, e o palco fica mais perto dos ouvidos, com
  menos coloração. Muda na hora, sem pausa.
- **Abertura** (em Configurações avançadas, no grupo Profundidade): o ângulo das
  caixas virtuais para cada lado da frente, de 15° a 90°. A barra para só
  nos pontos medidos: 15°, 20°, 25°, 30°, 35°, 40°, 45°, 47° e de 5 em 5
  até 90°. Mais aberto, o palco fica mais largo; mais fechado, o som se
  junta no centro. A Intensa leva o timbre às mesmas curvas em todos os
  ângulos, então nela a abertura muda sobretudo a largura, não o timbre.
- **Altura** (no mesmo grupo): −15°, 0°, 15° ou 30° em relação à altura dos
  ouvidos. A impressão de altura é fraca: as medições são de uma cabeça
  artificial, não da sua, e boa parte da pista de altura mora no timbre,
  que as vozes corrigem.

Não há caixas atrás da cabeça. Mudar a abertura ou a altura carrega de novo
o grafo do dispositivo com as medições daquele ângulo, então o som pausa por
cerca de um segundo; a barra aplica o ângulo quando você a solta, ou meio
segundo depois da última tecla, e mostra um indicador de carregamento até o
grafo tocar no ângulo novo. Com Desligado, Abertura e Altura ficam
indisponíveis, com uma linha que explica por quê.

## Simulação de profundidade (HRTF)

A HRTF simula as caixas com medições feitas numa cabeça artificial. Há duas,
do banco SADIE II: a Neumann KU100 (o padrão) e a KEMAR. Escolha em Configurações
avançadas ou com `bigsound head-model KEMAR`.

Trocar de modelo carrega de novo o grafo do dispositivo, então o som pausa
por um instante. O modelo faz parte do perfil: um perfil seu o guarda pelo
nome, e um perfil sem modelo toca a KU100.

## Medições da sua cabeça (SOFA)

Você também pode usar medições da própria cabeça, ou de outra, num arquivo
SOFA (AES69, `SimpleFreeFieldHRIR`, até 64 MiB). Use **Carregar medições da sua cabeça
(SOFA)…** na lista da **Simulação de profundidade (HRTF)**, ou
`bigsound head-model load <arquivo.sofa>` no terminal.

O BigSound lê o arquivo num processo à parte, com limite de memória e de
tempo, e monta os conjuntos Natural e Intensa como faz com a KU100 e a
KEMAR; nenhum serviço do BigSound precisa estar rodando. O resultado fica em
`~/.local/share/bigsound/hrtf/<sha256>/`. Leva alguns segundos, enquanto a
linha diz que está montando o modelo, e então o modelo passa a tocar como
"Arquivo próprio: <nome>".

Um arquivo que não serve (danificado, cortado, sem as duas orelhas, maior
que 64 MiB ou que leva mais de dois minutos para ler) é recusado com um
aviso que traz o motivo e oferece escolher outro, e nada dele fica guardado.

Um modelo guardado por uma versão antiga do BigSound, sem todos os
conjuntos que esta versão toca, ganha esses conjuntos quando a sessão começa
ou quando você o escolhe de novo; até lá, o dispositivo toca o Neumann KU100.

O perfil guarda o modelo como `"hrtf": {"sofa": {"name", "sha256"}}`. Um
perfil exportado leva o próprio arquivo SOFA dentro dele, em base64. Ao
importar o perfil em outro computador, o BigSound grava o arquivo e monta os
conjuntos de novo.

## Meus perfis

**Salvar como perfil…** guarda os ajustes do momento com qualquer nome de
até 64 caracteres. O perfil lembra o tipo de dispositivo em uso no campo
`base`.

O arquivo de um perfil seu é `~/.config/bigsound/profiles/99-user-<nome>.json`,
com o nome em minúsculas, só letras e números ligados por `-`. O nome
exibido fica dentro do JSON. Importar um perfil com um nome que já existe
acrescenta " (2)".

```sh
bigsound profile save "Filmes no sofá"
bigsound profile rename "Filmes no sofá" "Filmes"
bigsound profile import Filmes.bigsound.json
bigsound profile delete "Filmes"
```

## Perfis próprios em arquivo

Os perfis ficam em `/usr/share/bigsound/profiles/` e em
`~/.config/bigsound/profiles/` (ou `$XDG_CONFIG_HOME/bigsound/profiles/`).
Um perfil seu com o mesmo nome de um incluído toma o lugar dele.
Um arquivo cujo `name` é vazio ou só espaços, tem um caractere de controle ou passa de
256 bytes fica de fora, com um aviso; a janela e o `profile save` aceitam
nomes de até 64 caracteres sem espaços nas pontas.

A janela e o comando leem essa pasta cada vez que leem o estado. Depois de
editar um arquivo nela, publique o perfil para os dispositivos que o tocam:

```sh
bigsound sync
```

Só os arquivos `99-user-*.json` aparecem em **Meus perfis**. Um perfil com
outro nome de arquivo aparece em `bigsound profile list` e se aplica com
`bigsound profile apply`.

## Regras do Automático

Quem escolhe o perfil do Automático é o script do BigSound no WirePlumber,
pelas regras da seção `bigsound.rules` de `80-bigsound.conf`, também com a
janela fechada. Vale a última regra que reconhece a saída. Uma regra compara
as propriedades do nó da saída (`node.name`, `device.api`,
`device.form-factor`, `device.profile.pro`...), o nome do conector em uso
(`route.name`) e o que você disse da saída (`bigsound.answer`, `headphone`
ou `recording`). Um valor que começa com `~` é uma expressão regular POSIX
estendida, e `null` reconhece uma propriedade ausente.

Para mudar a escolha, acrescente regras num arquivo seu em
`~/.config/wireplumber/wireplumber.conf.d/`, por exemplo
`90-bigsound-regras.conf`, e reinicie o WirePlumber
(`systemctl --user restart wireplumber`). As suas regras vêm depois das
incluídas e vencem onde as duas reconhecem a saída:

```text
bigsound.rules = [
    {
        matches = [ { node.name = "~^alsa_output\\.usb-Minha_Caixa" } ]
        actions = { profile = "Laptop Speaker" }
    }
]
```

Sem um ajuste seu, o script toca os perfis incluídos, que a seção
`bigsound.profiles` guarda. O campo `match_patterns` de perfis antigos é
ignorado.

## Ajustes por dispositivo

Um ajuste feito num perfil fica com o dispositivo em que foi feito. Ao
voltar a ouvir nele (outra saída, reinício do WirePlumber ou da sessão), o
BigSound reaplica o perfil, escolhido ou automático, com os controles
alterados. A janela e `bigsound status` indicam quando o perfil está
ajustado, e **Voltar ao padrão** reaplica o perfil sem os ajustes.

Se o perfil escolhido deixou de existir, ou o Automático passa a escolher
outro, o dispositivo toca o perfil do Automático sem os ajustes.

O BigSound lembra os 16 dispositivos ajustados mais recentemente, em
`~/.config/bigsound/device-controls.json`. Só as diferenças em relação ao
perfil são guardadas, então os outros controles acompanham as atualizações
do perfil. Para usar um ajuste em outros dispositivos, salve-o como perfil.

## Perfis de versões anteriores

Um perfil seu guarda a versão do formato em `version`. Um de versão
anterior carrega convertido para o formato atual:

- O atraso do crossfeed guardado como atraso total perde o atraso do filtro
  (280 µs com corte em 700 Hz viram 53 µs).
- Sem os controles de espacialização, ela carrega desligada e o
  equalizador plano.
- Sem `bigloud:release_ms`, a recuperação é 50 ms; sem `bigloud:limiter`, o
  limitador fica ligado.
- Sem `base`, o perfil conta como `caixas`.
