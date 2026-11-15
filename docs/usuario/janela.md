# A janela do BigSound

Este guia percorre a janela página por página: o que cada controle mostra e o
que muda quando você mexe nele.

A janela tem duas colunas, sempre à vista; a largura mínima é 770 px. À
esquerda fica a lista de páginas, cada uma com o seu estado embaixo do nome:

| Página | O estado mostra | Exemplo |
|---|---|---|
| Processamento de áudio | se está ligado e para que está otimizado | Ligado · Automático |
| Programas | quantos programas tocam, usam o microfone e gravam o som | 2 tocando · 1 usando o microfone |
| Saída | o dispositivo em uso e o volume | Notebook · 72% |
| Entrada | o dispositivo em uso e o volume | Mic. interno · 100% |
| Placas e perfis | quantas placas de som existem | 3 placas |

O menu principal (☰, ou `F10`) tem **Salvar como preset…**, **Importar
preset…**, **Exportar preset…**, **Relatório de diagnóstico…** e **Sobre o
BigSound**. O relatório é o de `bigsound doctor`, num diálogo com
**Copiar**; está em [Diagnóstico](diagnostico.md#relatar-um-problema). Os
atalhos de teclado estão no [README](../../README.md#uso).

A roda do mouse sobre uma barra rola a página, para que descer por uma
página de volumes não mude o que passa embaixo do ponteiro. A barra só
responde à roda quando tem o foco do teclado, depois de um clique nela ou de
chegar a ela com `Tab`. As setas do teclado e os leitores de tela mudam a
barra como sempre.

A janela abre na hora e acompanha o serviço do BigSound sem consultas
periódicas: uma mudança feita pelo terminal, ou um dispositivo conectado,
aparece assim que acontece. Se uma alteração falha, a janela mostra o erro e
os controles voltam ao valor que o serviço confirmou.

## Processamento de áudio

![Página Processamento de áudio: o processamento ligado, nada tocando agora nos alto-falantes, Otimizado para em Automático, Som envolvente e Ajustes rápidos](../../assets/screenshots/main-light.png)

O cartão do topo diz o estado em uma palavra:

- **Ligado**: o dispositivo em uso toca pelo BigSound.
- **Nada tocando agora**: ligado, e nenhum som passou ainda pelo
  dispositivo em uso; o processamento começa com o primeiro som.
- **Desligado**: o som toca sem processamento.
- **Sem processamento**: um módulo falhou e o som passa sem os ajustes. Uma
  faixa no topo da página oferece **Recarregar**.

Ao lado ficam o nome do dispositivo em uso e o interruptor que liga e
desliga o processamento; clicar na palavra também o aciona.

**Você mudou estes ajustes.** aparece quando algum controle difere da otimização,
com **Voltar ao padrão** e **Salvar como preset…**. Num dispositivo Bluetooth, uma
linha avisa que o volume máximo está limitado. Um Bluetooth que não se
declara fone pergunta **Parece um fone?**, com **Otimizar para fones de
ouvido** e um botão para dispensar a pergunta.

**Otimizado para** fica em **Automático**, a escolha para o tipo de
dispositivo reconhecido, ou em **Escolher**. **Escolher** mostra seis
ladrilhos (Alto-falantes do notebook, Fones de ouvido, Caixa Bluetooth, TV
ou monitor, Caixas de som e Neutro) e os seus **Meus presets**.

Cada preset tem um menu ⋮, também aberto pelo clique direito, com
Renomear…, Exportar… e Excluir. Excluir pergunta antes, porque os ajustes do
preset se perdem e não há como desfazer.

**Som envolvente** escolhe Desligado, Suave, Natural ou Intensa, e a linha
embaixo dos botões diz o que a escolha faz. A **Quantidade** de cada
escolha fica em Ajustes avançados.

Os **Ajustes rápidos** são Grave, Clareza e **Volume uniforme**, que deixa
falas baixas e cenas altas num volume parecido (é um compressor). O número
de cada um vai de 0 a 100 e diz quanto do efeito entra; não é uma
porcentagem do volume. Cada barra marca o valor da otimização em uso, e o
número ao lado aceita digitação.

Com o processamento desligado, a otimização e a profundidade ficam
indisponíveis e os ajustes rápidos somem. O que cada escolha faz está em
[Perfis e presets](perfis-e-presets.md).

## Ajustes avançados

![Ajustes avançados: Reforço de grave, Clareza e Estéreo com seus controles](../../assets/screenshots/advanced-light.png)

Os controles aparecem na ordem em que o som passa por eles:

1. Reforço de grave: frequência e filtrar o grave original.
2. Clareza.
3. Estéreo: largura e centro do grave.
4. Profundidade: modelo de cabeça, quantidade, abertura e altura.
5. Equalizador, que abre a página Equalizador.
6. Volume e proteção: ganho de entrada, proteção contra estouro, teto de
   saída e recuperação.

As barras de valor contínuo marcam o valor da otimização em uso, e o número
delas aceita digitação.

O grupo **Profundidade** tem o **Modelo de cabeça (HRTF)**, a
**Quantidade**, de 0 a 100 % (50 % por padrão), que diz quanto o som sai de
dentro da cabeça, misturando o som direto com o das caixas virtuais, e a
**Abertura** e a **Altura** das caixas virtuais. Abertura e Altura param só
nos ângulos medidos e mostram o ângulo em graus ("47°"). O ângulo vale
quando você solta a barra, ou meio segundo depois da última seta do
teclado; enquanto o som carrega no ângulo novo, cerca de um segundo, um
indicador gira ao lado do número. Com a profundidade em Desligado ou Suave,
as três barras ficam indisponíveis e o grupo diz que valem com Natural ou
Intensa. O que cada
uma faz ao som está em
[Perfis e presets](perfis-e-presets.md#profundidade).

## Equalizador

![Equalizador: seis faixas de 100 Hz a 12 kHz em 0 dB, com Plano e Voltar ao padrão](../../assets/screenshots/equalizer-light.png)

Seis faixas, de 100 Hz a 12 kHz, sobre a curva da soma delas. A curva é
calculada com os mesmos filtros que tocam o som, a 48 kHz, e a legenda diz
de quanto a quanto ela vai.

**Plano** zera as faixas, e **Voltar ao padrão** volta ao equalizador da
otimização. Em Ajustes avançados, a linha Equalizador diz "Da otimização",
"Plano" ou "Personalizado".

## Programas

![Página Programas: Jogo, Rádio com a capa e a faixa que toca, Sons do sistema e um gravador](../../assets/screenshots/programs-light.png)

**Tocando agora** tem uma faixa por programa que toca, na ordem em que
começaram, e **Sons do sistema** no fim. **Programas ouvindo o microfone
ou gravando o som** tem uma faixa por programa que grava, e a linha embaixo
do nome diz o que ele ouve: "Ouvindo o Microfone interno" ou "Gravando o
que toca em Alto-falantes". A página se alarga com a janela até cerca de
1000 pixels.

Cada faixa tem o ícone e o nome do programa, a linha do que ele toca logo
abaixo do nome, o volume com o nível do som, o mudo, a porcentagem que
aceita digitação e, num som de dois lados ou mais, **Cada lado** (ou
**Cada canal**), que dá a cada lado o seu volume:

- A faixa de um programa que toca tem o botão de saída, com o nome curto do
  dispositivo onde ele toca, e **Voz** (veja
  [Destacar a voz](destacar-a-voz.md)).
- A faixa de um programa que grava tem o botão de entrada, com os
  microfones e "O que toca em …" para cada saída; com o processamento
  ligado, essa escolha diz "(sem os ajustes do BigSound)", porque a
  gravação recebe o som antes do processamento.

O menu do botão de saída ou entrada começa por "Sempre o dispositivo em
uso", o padrão. Um programa preso a outro dispositivo fica com o botão
tingido.

Quando um player de mídia (MPRIS) combina com o programa, a faixa usa o que
o player diz:

- A linha embaixo do nome mostra título — artista · álbum, as partes que o
  player informa, e "· Pausado" quando pausado. Uma linha longa termina em
  "…"; parar o ponteiro sobre ela mostra o texto inteiro.
- No lugar do ícone aparece a capa do álbum, quando o player aponta um
  arquivo do computador. Uma capa na internet não é baixada: a faixa fica
  com o ícone do programa.
- Quando o programa se apresenta só com o nome do executável, a faixa usa o
  nome e o ícone que o player dá a si mesmo.
- Os botões de faixa anterior, tocar ou pausar e próxima faixa ficam antes
  do botão de saída. Anterior e próxima aparecem quando o player tem uma
  lista para percorrer, e ficam apagados quando não há faixa para onde ir.

Sem player, a linha mostra o título que o próprio programa dá ao som, quando
ele dá um. **Sons do sistema** é o volume com que começa todo som de aviso
da área de trabalho.

## Saída, Entrada e Placas e perfis

Estas páginas fazem o que o pavucontrol faz. Todo volume é a mesma faixa:
nome e detalhe do aparelho, "Em uso", as ferramentas e, embaixo, o mudo, a
barra de 0 a 153 % com uma marca em 100 % e o nível do som dentro dela. O
número aceita digitação, e a dica dele mostra o valor em dB. Acima de 100 %,
a nota "Acima de 100%, o som pode distorcer." leva à **Proteção contra
estouro**.

**Saída** lista as saídas na ordem do sistema:

- O botão de rádio, ou o nome, põe uma saída em uso sem tirá-la do lugar.
- **Mais ajustes** abre, primeiro, **Volume de cada lado** (num aparelho
  de dois canais) ou **Volume de cada caixa** (num de mais canais, como um
  5.1); um aparelho de um canal só não tem essa parte. Ligada, ela dá um
  volume a cada canal do perfil atual, e numa saída cada canal tem
  **Testar**: um som de um segundo só naquele canal, que passa pelo
  processamento. Numa entrada de mais de dois canais ela se chama
  **Volume de cada canal**. Depois vêm o conector, **Sincronizar com a
  imagem**, que atrasa ou adianta o som de −500 a 500 ms, e, no HDMI ou
  S/PDIF, os formatos que o aparelho decodifica. Embaixo, só para ler, o
  **Formato em uso**, em que o PipeWire abriu o aparelho, como "2 canais,
  48 kHz, S32LE"; um aparelho que ninguém usa fica suspenso e mostra
  "nenhum, nada tocando". Entrada tem a mesma linha.
- Um Bluetooth reconhecido como caixa pergunta "Parece um fone?".

**Entrada** lista as entradas com os mesmos controles:

- Um fone Bluetooth que toca música tem o microfone desligado para a música
  tocar melhor; ele aparece embaixo das entradas, como "Microfone do …",
  com **Usar este microfone**, que põe o fone no perfil de conversa.

- **O som que toca, para gravação** tem uma faixa por saída. O volume e o
  mudo dela valem só para quem grava aquela saída, e a faixa diz quem grava
  agora. Quem grava uma saída recebe o som antes do BigSound: com o
  processamento ligado, a faixa diz "sem os ajustes do BigSound".
- **Abrir o app Microfone** aparece quando o aplicativo de microfone do
  BigLinux está instalado.

**Placas a conferir** aparece acima da lista, em Saída e em Entrada, quando
o perfil de uma placa é o motivo de ela não dar som ali, ou de dar som pior
do que poderia; com a lista vazia também. Cada linha diz a placa e a causa,
e **Ligar** ou **Usar** troca a placa para o perfil que resolve. A troca
vale na hora e pode ser desfeita em Placas e perfis; a linha some quando o
PipeWire mostra o perfil novo. As causas e a escolha do perfil estão em
[Diagnóstico](diagnostico.md#sem-som-numa-saída-ou-entrada).

**Placas e perfis** tem o perfil de cada placa, o codec do Bluetooth, o
caminho para os formatos e o teste das caixas de uma TV. Os perfis mais
comuns aparecem pelo uso, com o nome técnico embaixo na lista: num
Bluetooth, **Música (melhor som, sem microfone)** e **Conversa (com
microfone, som mais simples)**; numa placa interna, **Alto-falantes e
microfone**; em qualquer placa, **Desligada (sem som)**. Duas configurações
do WirePlumber valem para todos os dispositivos:

- **Todas as saídas em mono** (`node.features.audio.mono`): os dois lados
  tocam o mesmo som, útil para quem ouve de um ouvido só.
- **Ligar o microfone do Bluetooth sozinho**
  (`bluetooth.autoswitch-to-headset-profile`).

O nível do som só é medido nas faixas da página à vista, numa saída que
toca ou numa entrada que algum programa grava. Com a janela escondida ou
minimizada, ou em outra página, nada é medido.
