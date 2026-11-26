# A janela do BigSound

Este guia percorre a janela página por página: o que cada controle mostra e o
que muda quando você mexe nele.

A janela tem duas colunas, sempre à vista; a largura mínima é 770 px. À
esquerda fica a lista de páginas, cada uma com o seu estado embaixo do nome:

| Página | O estado mostra | Exemplo |
|---|---|---|
| Ouvir | onde o som toca e o volume, ou em quantos lugares | Notebook · 72%, 2 lugares |
| Falar | o microfone em uso e o volume | Mic. interno · 100% |
| Programas | quantos programas tocam, usam o microfone e gravam o som | 2 tocando · 1 usando o microfone |
| Dispositivos | quantas placas de som e fones Bluetooth estão conectados | 3 conectados |

Acima delas fica **Início**, com um cartão para onde o som toca e outro
para o microfone em uso. Quando algo está errado, como o serviço de som
parado, um plugin que falhou ou a saída no mudo, uma frase no alto diz o
quê, com o botão que resolve; com tudo certo, a frase não aparece e a
barra lateral diz "Tudo certo". Enquanto um plugin
falhou, na saída ou num microfone, o item de Ouvir mostra um ícone de erro
no lugar do seu.

O menu principal (☰, ou `F10`) tem **Salvar como perfil…**, **Importar
perfil…** e **Exportar perfil…**; depois **O que está acontecendo?…** e
**Relatório para o suporte…**; e **Sobre o BigSound**. O primeiro diálogo
lista sintomas e o que fazer com cada um, e é o que a linha **Algo errado
com o som?** do Início abre; está em
[Diagnóstico](troubleshooting.md#o-que-está-acontecendo). O relatório confere a
instalação com `bigsound doctor` para quem ajuda você; está em
[Relatar um problema](troubleshooting.md#relatar-um-problema). Sobre traz, em
Créditos, os projetos que criaram os modelos dos filtros de voz. Os
atalhos de teclado estão no [README](../../../README.md#use).

`bigsound-app --input` abre a janela na página **Falar**, ou leva a ela a
janela que já está aberta. É o que **Abrir configurações…**, no applet do
filtro de microfone na bandeja do Plasma, faz.

Todo número ao lado de uma barra aceita digitação: clique nele, ou chegue
a ele com `Tab` e aperte `Enter`, digite o valor e confirme com `Enter`;
`Esc` desiste. Embaixo aparece a faixa aceita ("De 0% a 153%"). Um volume
no mudo diz **Mudo** no lugar da porcentagem, na cor de aviso.

A roda do mouse sobre uma barra rola a página, para que descer por uma
página de volumes não mude o que passa embaixo do ponteiro. A barra só
responde à roda quando tem o foco do teclado, depois de um clique nela ou de
chegar a ela com `Tab`. As setas do teclado e os leitores de tela mudam a
barra como sempre.

A janela abre na hora e acompanha as configurações do BigSound sem
consultas periódicas: uma mudança feita pelo terminal, ou um dispositivo
conectado, aparece assim que acontece. Ela não precisa de um serviço do
BigSound, nem para o **Voz**. Se uma alteração falha, a
janela diz por quê (outro programa alterando as configurações, nenhum
dispositivo de som em uso, o WirePlumber sem a configuração do BigSound) e os
controles voltam ao que as configurações guardam.

## Ouvir

![Página Ouvir: tocando em Alto-falantes, o medidor com Bom nível, o volume com Testar o som, Melhorar o som, Som envolvente e Ajustar ao meu gosto](../../../assets/screenshots/main-light.png)

Ouvir junta onde o som toca e como ele soa. O primeiro cartão diz
**Tocando em:** e o nome da saída em uso, com o modelo embaixo.

**Trocar** abre a lista das saídas, cada uma com o ícone, o nome e o
modelo; a em uso tem a marca. Num Bluetooth a lista avisa: "O som chega um
pouco atrasado, e o volume máximo é limitado". Escolher uma saída passa o
som para ela. Com duas saídas ou mais, a lista termina em **Tocar em mais
de um lugar ao mesmo tempo…**, que troca a lista por caixas de marcar, com
a saída em uso já marcada: "Escolha 2 ou mais lugares", a nota "O som pode
ficar um pouco fora de sincronia entre eles.", **Voltar a um lugar só** e
**Tocar nos N**, que vale com duas ou mais marcadas. Se a saída em uso não
estiver entre elas, a primeira marcada passa a ser a saída em uso.

Com o som em vários lugares, o cartão diz **Tocando em 2 lugares** (ou
quantos forem), "Alto-falantes e TV, ao mesmo tempo", e mostra um volume
para cada lugar, cada um com o seu processamento. **Acertar a sincronia**
vai de −200 a +200 ms: positivo atrasa os outros lugares, negativo atrasa
a saída em uso. **Voltar a um lugar só**, em Trocar, devolve o som só à
saída em uso; o acerto fica guardado para a próxima vez. Um programa que
você mandou para uma saída em Programas continua só nela. A
[linha de comando](command-line.md#tocar-em-mais-de-um-lugar-ao-mesmo-tempo)
diz como o atraso entre as saídas é medido.

Embaixo do nome fica o medidor de nível com a palavra à direita: "Bom
nível", "Baixo", "Quase alto demais" ou "Alto demais". O medidor lê o som
depois do volume da saída. Parado, ele diz "Nada tocando", "Mudo" ou
"Sem serviço de som". Ele só mede enquanto a página está à vista e algo
toca; a janela escondida ou minimizada não mede nada.
**Detalhes** abre o analisador: **Agora / Pico** em dB, a barra de nível
com a régua de −50 a −10 dB, uma barra por faixa de 60 Hz a 10,5 kHz com o
pico que ela segurou, as linhas de −20, −40 e −60 dB e as frequências
embaixo. Ele abre fechado. Com o som perto do máximo, o cartão avisa: "**Alto demais: pode
distorcer.** Abaixe aqui e aumente no receiver ou na caixa de som."

Depois vêm o volume da saída em uso, com o botão de mudo, e **Testar o
som**, que "Toca um som curto, em volume moderado" e pergunta **Você ouviu
o som?** (veja [Saídas de som](#saídas-de-som-e-microfones)).
Num Bluetooth, uma linha diz: "Bluetooth: o volume máximo é limitado e o
som chega um pouco atrasado. Para tocar ou gravar ao vivo, use cabo."

Quando o computador vê por que não há som, o cartão diz o motivo numa
linha, com um botão que resolve. A janela confere, nesta ordem, o que ela
já lê do serviço de som:

| O cartão diz | Quando | O botão |
|---|---|---|
| Nenhum aparelho de som encontrado | não há placa de som nem Bluetooth que toque, e nenhuma placa daria som em outro modo | **Ver os aparelhos** abre Dispositivos |
| Sem som: a placa de som … está desligada / agora só grava | não há saída, e o modo da placa é o motivo | **Conferir a placa de som** leva ao botão que resolve em Placas a conferir |
| Sem som: nada está conectado onde … toca | a placa diz que nada está ligado para o modo da saída em uso, como um HDMI sem tela | **Conferir a placa de som** |
| Sem som: … está no mudo | a saída em uso está no mudo | **Ativar o som** |
| Sem som: o volume está em 0 % | o volume da saída em uso é 0 % | **Mostrar o volume** põe o foco no volume |
| … está no mudo | o único programa que toca está no mudo | **Ativar o som** tira o programa do mudo |

Uma saída padrão que não é placa de som nem Bluetooth, como um filtro, não
é conferida. A linha some assim que o motivo deixa de valer.

Um Bluetooth que não se declara fone pergunta **Parece um fone?**, com
**Otimizar para fones de ouvido** e um botão para dispensar a pergunta. Uma
saída USB que não se declara fone nem caixa pergunta **Você usa este
dispositivo para gravar ou transmitir?**, com **Usar som original** e um
botão para dispensar a pergunta; as duas respostas ficam lembradas para o
dispositivo.

**Melhorar o som** liga e desliga as melhorias do BigSound em todos os
dispositivos. Embaixo dele, uma linha diz o que ele faz agora:

- **Mais grave, vozes claras e volume firme**: o dispositivo em uso toca
  pelo BigSound, ou começa a tocar com o primeiro som.
- **Sem melhorias neste aparelho, por sua escolha.**: você escolheu Som
  original para o dispositivo em uso.
- **Desligado**: o som toca sem processamento.
- **Parado**: o WirePlumber está sem a configuração do BigSound, e a linha
  mostra o comando que o reinicia, ou um plugin falhou. Uma faixa no topo
  da página diz qual módulo e oferece **Tentar de novo**, que apaga a marca
  e carrega o processamento de novo; se o plugin falhar outra vez, a marca
  e a faixa voltam. A mesma faixa aparece quando um plugin marcado deixa
  um microfone sem os filtros.

**Tipo de som** diz para que o som está otimizado e abre a página dele:
**Otimizado para** fica em **Automático**, a escolha para o tipo de
dispositivo reconhecido, ou em **Escolher**. **Escolher** mostra seis
ladrilhos (Alto-falantes do notebook, Fones de ouvido, Caixa Bluetooth, TV
ou monitor, Caixas de som e **Som original (sem melhorias)**) e os seus
**Meus perfis**. O Automático também pode escolher Som original, como numa
interface de áudio; a linha dele diz então "Som original (sem melhorias)".
Cada perfil seu tem um menu ⋮, também aberto pelo clique direito, com
Renomear…, Exportar… e Excluir. Excluir pergunta antes, porque os ajustes do
perfil se perdem e não há como desfazer.

Em **Som original (sem melhorias)**, "O BigSound não mexe no som deste
dispositivo; sem atraso". Num Bluetooth o ladrilho diz "Sem melhorias; fica
só a proteção do Bluetooth contra distorção". Enquanto o dispositivo em uso
toca o som original, Saídas de som marca a faixa dele com **Em uso · Som
original**, e Som envolvente, Configurações rápidas, Configurações avançadas e o
Equalizador ficam indisponíveis com a nota "Este dispositivo toca o som
original.": o BigSound recusa mudá-los. Escolha outro ladrilho para voltar
a ajustar o som. O que o Som original faz está em
[Perfis](profiles.md#som-original).

**Som envolvente** escolhe Desligado, Suave, Natural ou Intensa, e a linha
embaixo dos botões diz o que a escolha faz. A **Quantidade** de cada
escolha fica em Configurações avançadas.

**Ajustar ao meu gosto** abre a página dos ajustes finos:

- **Você mudou estas configurações.** aparece quando algum controle difere da
  otimização, com **Voltar ao padrão** e **Salvar como perfil…**.
- Os **Configurações rápidas** são Grave, Clareza e **Volume uniforme**, que
  deixa falas baixas e cenas barulhentas num volume parecido (é um compressor).
  O número de cada um vai de 0 a 100 e diz quanto do efeito entra; não é
  uma porcentagem do volume. Cada barra marca o valor da otimização em
  uso, e o número ao lado aceita digitação.
- **Mais opções** leva ao **Equalizador**, aos **Configurações avançadas** e a
  **Saídas de som**.

Com o processamento desligado, Tipo de som e Som envolvente ficam
indisponíveis e os ajustes rápidos somem. O que cada escolha faz está em
[Perfis](profiles.md).

## Falar

![Página Falar: Microfone interno com Trocar, o medidor, Detalhes, o volume, Ajustar volume para minha voz e Ouvir minha voz; Tirar ruído de fundo com Leve e Alta qualidade e a intensidade, Só a minha voz e Remover eco; Som da voz e Mais opções](../../../assets/screenshots/speak-light.png)

Falar é a página do microfone em uso. O primeiro cartão diz o nome dele,
como "Microfone interno", e embaixo "Você fala por este microfone" com o
modelo.

**Trocar** abre a lista dos microfones, **Falar por**, cada um com o ícone,
o nome e o modelo; o em uso tem a marca. Escolher um passa a gravar dele.
Com dois microfones ou mais, a lista termina em **Ajustar cada
microfone…**, que abre **Microfones**, onde cada um tem o seu volume e os
seus ajustes (veja [Microfones](#saídas-de-som-e-microfones)).
O mesmo Trocar fica no cartão Falar do Início.

Embaixo do nome fica o medidor, com a palavra à direita: "Bom nível",
"Baixo", "Quase alto demais" ou "Alto demais". Ele só mede enquanto algum
programa grava o microfone; parado, diz "Microfone sem uso agora", "No
mudo" ou "Sem serviço de som". **Detalhes** abre o mesmo analisador de
Ouvir, com o som do microfone. Depois vêm o volume do microfone, com o
botão de mudo, **Ajustar volume para minha voz**, que abre
[Ajustar volume](#ajustar-volume), e **Ouvir minha voz**, que toca
o microfone 2 s depois na saída em uso e vira **Parar de ouvir**. Use fones
de ouvido: nas caixas, o som volta para o microfone.

O segundo cartão limpa a voz, com um interruptor para cada filtro:

- **Tirar ruído de fundo** "Remove barulhos do ventilador, teclado e
  outros." Ligá-lo liga também os filtros dos microfones, se estavam
  desligados.
- **Leve** e **Alta qualidade** escolhem o filtro. O **?** explica: Leve é
  rápido e tira o barulho comum; Alta qualidade tira mais e usa mais o
  computador. Em **Detalhes técnicos**, Leve é o DeepFilterNet3 (cerca de
  40 ms de atraso) e Alta qualidade o DPDFNet-2 de 48 kHz (cerca de 60 ms;
  uns 5 vezes mais processador).
- **Intensidade**, de 0 a 100 %, diz quanto do ruído sai; menos deixa a voz
  mais natural. A escolha do filtro e a intensidade só valem com o filtro
  ligado.
- **Só a minha voz** (experimental) "Mantém só a sua voz: outras vozes perto
  de você e a TV são removidas." Ele usa o VoxLock (aprende com 3 s da sua
  voz; cerca de 24 ms de atraso, um núcleo inteiro do processador) no lugar
  de Leve ou Alta qualidade, por isso os dois interruptores nunca ficam
  ligados juntos: ligar um desliga o outro, e Tirar ruído de fundo diz "Só
  a minha voz também tira o ruído". Desligar Só a minha voz desliga o
  filtro de ruído, que guarda Leve ou Alta qualidade para quando você o
  ligar de novo.
- **Remover eco** liga o cancelamento de eco no modo Automático, ou o
  desliga. Embaixo, uma linha diz o que ele faz agora: ligado, "Quem está
  na chamada não ouve a própria voz de volta"; ou "Desligado com fones".

Sem nenhuma configuração sua, Tirar ruído de fundo começa ligado, com Leve
na intensidade máxima, e Remover eco em Automático.

### Só a minha voz

Só a minha voz precisa do pacote `voxlock-native` e de um computador que
rode o VoxLock sem atrasar o som. A janela pergunta isso ao
`biglinux-microphone-cli voice-print show` cada vez que Falar aparece e
depois de gravar ou apagar a voz; a primeira pergunta depois de instalar
ou atualizar o pacote mede o processador por alguns segundos. Sem o
pacote, o interruptor fica indisponível com a linha "Só a minha voz: Não
instalado."; num computador lento demais, com "Só a minha voz: Este
computador não consegue usar isto sem atrasar o som.".

Ligar Só a minha voz sem uma voz gravada abre **Gravar sua voz**:
leia em voz alta, sozinho, o texto do cartão. O medidor mostra o nível,
a barra enche só enquanto ele ouve voz, até 6 s de voz (20 s no máximo),
e a linha embaixo diz "Ouvindo sua voz…" ou, em negrito, "Fale um pouco
mais alto". **Cancelar**, fechar o diálogo ou fechar a janela param a
gravação e deixam a voz que havia. No fim, "Sua voz foi gravada" traz
**Usar**, que liga Só a minha voz, e **Gravar de novo**. Se ele ouviu
voz de menos, ou a gravação falhou, a página diz por quê, com **Tentar de
novo**. A gravação fica só neste computador, em
`~/.local/share/voxlock-native/voice.f32`. Com uma voz gravada, o
interruptor vale na hora.

Com Só a minha voz em uso, embaixo dele aparecem **Gravar de novo** e
**Excluir minha voz**. Excluir pergunta antes ("Excluir a sua
voz?"): o BigSound volta a usar Leve em todos os microfones que usavam
Só a minha voz, e a voz é apagada.

Se o pacote sai ou a voz some depois da escolha, o microfone toca Leve no
lugar, e o cartão diz por quê: "O microfone está usando Leve: não há voz
gravada para Só a minha voz.", com **Gravar sua voz**, ou "O microfone
está usando Leve: Só a minha voz não está instalado (o pacote
voxlock-native).".

Quando um plugin falha e tira os filtros do microfone em uso, uma faixa no
alto de Falar diz qual, como em Ouvir, com **Tentar de novo**.

Estes controles mudam os filtros que o microfone em uso toca: os de todos
os microfones, ou os próprios dele, se ele tem. Neste caso, o cartão diz
"Só para …, que tem filtros próprios".

O cartão **Som da voz** escolhe entre **Natural** ("Sua voz como ela é",
o equalizador desligado), **Podcast** ("Mais corpo e brilho, como no
rádio") e **Personalizado**, que mostra embaixo as dez faixas do
equalizador, de −40 a +40 dB.

**Mais opções** reúne o resto:

- **Voz**: **Igualar voz alta e baixa** (um compressor) e **Suavizar o
  chiado do S** (um de-esser), cada um com a sua intensidade. A descrição
  do grupo diz de quem são os filtros: quantos microfones seguem os de
  todos, ou que só valem para o microfone em uso.
- **Todos os microfones**: **Quando remover o eco** (**Automático**, que o
  remove quando o microfone pode ouvir as caixas de som e não com fones,
  **Sempre** ou **Desligado**); **Silenciar quando não falo**, que silencia
  o ruído que sobra enquanto você não fala, com a **Detecção de voz**, de
  **Muito sensível**, que mantém vozes baixas e deixa passar mais ruído, a
  **Muito rigorosa**, que silencia mais ruído e pode cortar palavras ditas
  em voz baixa; os dois só valem com o filtro de ruído ligado, e cada
  filtro guarda a sua escolha: no **Alta qualidade** ele começa desligado.
  Com o Leve (o DFN3) e um ajuste dele feito pela linha de comando
  (`dfn-snr-gate`, `dfn-post-filter` ou `dfn-startup-mute`), uma linha diz
  "Valores definidos pela linha de comando substituem os recomendados para
  o DFN3.", com **Voltar ao padrão**. **Filtros dos microfones** liga ou
  desliga os filtros de todos os microfones, também os próprios de cada um
  e o cancelamento de eco.
- **Microfones** abre a lista dos microfones, descrita abaixo.

## Configurações avançadas

![Configurações avançadas: Reforço de grave, Clareza e Estéreo com seus controles](../../../assets/screenshots/advanced-light.png)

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

O grupo **Profundidade** tem a **Simulação de profundidade (HRTF)**, a
**Quantidade**, de 0 a 100 % (50 % por padrão), que diz quanto o som sai de
dentro da cabeça, misturando o som direto com o das caixas virtuais, e a
**Abertura** e a **Altura** das caixas virtuais. Abertura e Altura param só
nos ângulos medidos e mostram o ângulo em graus ("47°"). O ângulo vale
quando você solta a barra, ou meio segundo depois da última seta do
teclado; um ângulo digitado vai para o ângulo medido mais perto. Enquanto
o som carrega no ângulo novo, cerca de um segundo, um indicador gira ao
lado do número. Com a profundidade em Desligado ou Suave,
as três barras ficam indisponíveis e o grupo diz que valem com Natural ou
Intensa. O que cada
uma faz ao som está em
[Perfis](profiles.md#profundidade).

## Equalizador

![Equalizador: seis pontos de 100 Hz a 12 kHz em 0 dB, com Plano e Voltar ao padrão](../../../assets/screenshots/equalizer-light.png)

Seis pontos, de 100 Hz a 12 kHz, sobre a curva da soma deles. A curva é
calculada com os mesmos filtros que tocam o som, a 48 kHz, e a legenda diz
de quanto a quanto ela vai.

**Plano** zera as faixas, e **Voltar ao padrão** volta ao equalizador da
otimização. Em Configurações avançadas, a linha Equalizador diz "Da otimização",
"Plano" ou "Personalizado".

## Programas

![Página Programas: os cartões de Jogo, de Rádio com a capa e a faixa que toca e de Notificações do computador, e o de um gravador](../../../assets/screenshots/programs-light.png)

**Tocando** tem um cartão por programa que toca, na ordem em que começaram,
e **Notificações do computador** no fim. **Gravando** aparece quando algum
programa grava, com um cartão para cada um. Sem nada tocando nem gravando,
a página mostra o cartão **Nada tocando**, e Notificações do computador continua
embaixo dele. Na barra lateral, Programas diz quantos tocam e quantos
gravam: "2 tocando · 1 gravando".

Um cartão de Tocando tem, na primeira linha:

- o ícone e o nome do programa, e ao lado do nome o que ele toca;
- embaixo do nome, o medidor do som dele com a palavra do nível ("Bom
  nível", "Alto demais"), "Em silêncio" quando nada soa e "Mudo" quando
  o programa está no mudo;
- o mudo e o volume com a porcentagem.

E na segunda:

- **Tocando em: Alto-falantes**, que abre o menu de onde o programa toca.
  O menu começa por "Sempre o dispositivo em uso", o padrão.
- Os botões do player de mídia, quando um combina com o programa (veja
  abaixo).
- **Voz mais clara**, que liga o filtro de voz só naquele programa; com
  ele ligado aparece **Ligar sempre neste programa** (veja
  [Voz mais clara](clearer-voice.md)).
- **Volume de cada lado** (ou **de cada canal**), num som de dois lados ou
  mais: mostra um volume para cada lado, com a porcentagem que aceita
  digitação. O volume do cartão mantém a diferença entre os lados.

Numa janela estreita o volume passa para uma linha própria, embaixo do
nome.

O cartão de **Notificações do computador** é o volume com que começa todo som de
aviso e de notificação. O medidor dele mostra o aviso que toca.

O cartão de um programa que grava tem o nome, o que ele ouve ("Ouvindo o
Microfone interno" ou "Gravando o que toca em Alto-falantes"), o ponto
vermelho com "Gravando" e o medidor do som que ele recebe. Embaixo:

- **Gravar de**, com os microfones e "O que toca em …" para cada saída; com
  o processamento ligado, essa escolha diz "(sem as melhorias do BigSound)",
  porque a gravação recebe o som antes do processamento. A saída em uso que
  toca o Som original não tem essa nota: quem a grava ouve o que ela toca.
- **Volume desta gravação**, com o mudo, que diz quanto o programa ouve de
  você ou do que toca.
- **Volume de cada lado**, como nos cartões de Tocando.

Quando um player de mídia (MPRIS) combina com o programa, o cartão usa o que
o player diz:

- Ao lado do nome aparecem o título, o artista e o álbum, as partes que o
  player informa, e "· Pausado" quando pausado. Um texto longo termina em
  "…"; parar o ponteiro sobre ele mostra o texto inteiro.
- No lugar do ícone aparece a capa do álbum, quando o player aponta um
  arquivo do computador. Uma capa na internet não é baixada: o cartão fica
  com o ícone do programa.
- Quando o programa se apresenta só com o nome do executável, o cartão usa
  o nome e o ícone que o player dá a si mesmo.
- O cartão aberto tem os botões de faixa anterior, tocar ou pausar e
  próxima faixa. Anterior e próxima aparecem quando o player tem uma lista
  para percorrer, e ficam apagados quando não há faixa para onde ir.

Sem player, o cartão mostra ao lado do nome o título que o próprio programa
dá ao som, quando ele dá um.

## Saídas de som e Microfones

Estas páginas fazem o que o pavucontrol faz. Todo volume é a mesma faixa:
nome e detalhe do aparelho, "Em uso", as ferramentas e, embaixo, o mudo, a
barra de 0 a 153 % com uma marca em 100 % e o nível do som dentro dela. O
número aceita digitação, e a dica dele mostra o valor em dB; a dica da
barra mostra o pico do som que chega, em dBFS ("Pico: −12,3 dBFS"). Acima
de 100 %, a nota "Acima de 100%, o som pode distorcer." leva à **Proteção
contra estouro**.

Numa entrada, e na saída em uso quando ela toca o Som original, a faixa
mostra **Alto demais** assim que o som chega ao máximo (0 dBFS), que é
quando ele distorce: "O som está distorcendo; abaixe o volume". A marca
fica até você clicar nela. Numa saída processada ela não aparece: o
limitador do BigSound segura o som abaixo do máximo.

Numa entrada que um programa grava, uma linha embaixo do volume diz o que
o nível significa, com as palavras do medidor de Falar: "Sem som" até
−60 dBFS, "Baixo" até −42 dBFS, "Bom nível" até −9 dBFS, "Quase alto
demais" até −3 dBFS e, acima disso, "Alto demais". O nível que ela lê cai devagar
depois de cada pico, para a palavra não mudar entre uma sílaba e outra. No
mudo, ou quando ninguém mais grava, a linha some.

**Saídas de som**, em Ouvir › Ajustar ao meu gosto, lista as saídas na
ordem do sistema:

- O botão de rádio, ou o nome, põe uma saída em uso sem tirá-la do lugar.
- **Testar o som**, na faixa da saída em uso, "Toca um som curto, em
  volume moderado": um segundo de 440 Hz a −20 dBFS, que passa pelo
  processamento e pelo volume da saída. Depois a faixa pergunta **Você
  ouviu o som?**, com **Sim** e **Não**. **Não** diz o motivo que a janela
  vê, com o botão que resolve (a mesma lista do primeiro cartão de
  Ouvir); se ela não vê nenhum, diz que o computador está tocando naquela
  saída e em que volume, e pede para conferir se a TV, a caixa ou o fone
  está ligado e com o volume aberto, com **Tentar outro aparelho**,
  que abre Trocar em Ouvir.
- **Mais configurações** abre, primeiro, **Volume de cada lado** (num aparelho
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
  "nenhum, nada tocando". Microfones tem a mesma linha.
- Na saída em uso, **Mais configurações** tem também **Corrigir meu fone** e
  **Ajustar à minha audição**, descritos abaixo.
- Um Bluetooth reconhecido como caixa pergunta "Parece um fone?".
- Tocar em mais de um lugar ao mesmo tempo fica em Trocar, em
  [Ouvir](#ouvir).

**Corrigir meu fone** toca na saída em uso a correção do modelo do seu
fone. Em [autoeq.app](https://autoeq.app), escolha o modelo, o formato
**Equalizer APO (ParametricEQ)** e baixe o `ParametricEQ.txt`; depois use
**Importar…** e escolha o arquivo. A linha diz o que vale, como "Correção
para Sennheiser HD 600 aplicada · 10 filtros". A chave desliga a correção
sem esquecê-la, **Trocar…** importa outra e a lixeira a remove. O BigSound
não baixa nem traz correções: o arquivo é o que você escolheu.

O BigSound lê do arquivo a linha `Preamp` e até 10 filtros `PK`, `LSC` e
`HSC` (`LS` e `HS` com Q), cada um com `Fc` de 10 Hz a 20 kHz, `Gain` de
−20 a 20 dB e `Q` de 0,1 a 10, e o pré-ganho de −30 a 12 dB; linhas de
comentário e filtros `OFF` não contam. Um arquivo com outra coisa (outro
tipo de filtro, `Channel`, `Include`, um valor fora da faixa, mais de
10 filtros, mais de 64 KiB) é recusado inteiro, com a linha e o motivo.

Enquanto a correção toca, o perfil deixa de tocar a curva do próprio
equalizador nesta saída: a curva do perfil Headphones é para fones em
geral, e o arquivo já corrige este. As faixas que você mudou nesta saída
continuam valendo. Desligada ou removida, a curva volta.

**Ajustar à minha audição** acerta o som para cada ouvido. Com o fone na
cabeça, o teste toca seis tons (250 Hz, 500 Hz, 1 kHz, 2 kHz, 4 kHz e
8 kHz) num ouvido e depois no outro. Cada tom começa baixo; **Mais alto**
e **Mais baixo** o mudam de 2 em 2 dB, de −80 a −20 dBFS, e **Estou
ouvindo** guarda o nível em que você mal o ouve. No fim, cada faixa de
cada ouvido sobe metade da distância até o tom que aquele ouvido melhor
ouviu, até 6 dB, e o volume dos dois ouvidos desce o quanto as faixas
juntas sobem no ponto mais alto, para nada estourar.

Durante o teste a saída toca sem os efeitos do BigSound (só a correção do
fone, se houver), para cada tom chegar a um ouvido só. Mudar o volume, a
saída em uso ou o conector interrompe o teste, porque os níveis já não se
comparam; fechar a janela do teste também. O resultado fica guardado para
aquela saída e conector. Isto não é um exame médico: o teste equilibra o
que cada ouvido escuta com este fone e não mede a audição.

Nenhuma correção toca no Som original nem com o processamento desligado.

**Microfones**, em Falar › Mais opções, lista as entradas com os mesmos
controles:

- Um fone Bluetooth que toca música tem o microfone desligado para a música
  tocar melhor; ele aparece embaixo das entradas, como "Microfone do …",
  com **Usar este microfone**, que põe o fone no modo de conversa.
- O ⌄ de cada microfone cuida do volume para a sua voz e dos filtros só
  daquele microfone; está em
  [Os filtros do microfone](#os-filtros-do-microfone).
- **O som que toca, para gravação** tem uma faixa por saída. O volume e o
  mudo dela valem só para quem grava aquela saída, e a faixa diz quem grava
  agora. Quem grava uma saída recebe o som antes do BigSound: com o
  processamento ligado, a faixa diz "sem as melhorias do BigSound", menos na
  saída em uso que toca o Som original.

**Placas a conferir** aparece acima da lista, em Saídas de som e em
Microfones, quando
o perfil de uma placa é o motivo de ela não dar som ali, ou de dar som pior
do que poderia; com a lista vazia também. Cada linha diz a placa e a causa,
e **Ligar** ou **Usar** troca a placa para o perfil que resolve. A troca
vale na hora e pode ser desfeita em [Dispositivos](#dispositivos); a linha
some quando o PipeWire mostra o perfil novo. As causas e a escolha do
perfil estão em [Diagnóstico](troubleshooting.md#sem-som-numa-saída-ou-entrada).

O nível do som só é medido nas faixas da página à vista, numa saída que
toca ou numa entrada que algum programa grava. Com a janela escondida ou
minimizada, ou em outra página, nada é medido.

## Dispositivos

![Página Dispositivos: os cartões de Fone Bluetooth com o codec e a chave do microfone, Áudio interno, TV ou monitor e Conectar um fone Bluetooth, e Todas as saídas em mono](../../../assets/screenshots/devices-light.png)

Dispositivos mostra um cartão para cada placa de som e cada fone ou caixa
Bluetooth, em duas colunas, ou numa só com a janela abaixo de 840 px. O
item da barra lateral conta os cartões: "3 conectados", "1 conectado" ou
"Nenhum conectado".

Cada cartão tem o ícone, o nome e, embaixo, o modelo: o chip de uma placa
interna ("Realtek ALC257"), o nome de um Bluetooth ("WH-1000XM4") ou, numa
saída de vídeo, a tela e o conector ("AVR-X1700H · HDMI / DisplayPort").
**Modo da placa de som** decide quais saídas e entradas a placa
oferece. Os modos aparecem pelo uso, com o nome técnico embaixo na
lista: primeiro **Desligado**, depois os modos com microfone, depois os que
só tocam e, por último, **Canais separados (avançado)**. Num Bluetooth,
**Ouvir e falar** e **Só para ouvir**. Nas outras placas, o nome diz o que a
saída toca e o que a entrada grava: **Som e microfone**, ou **Fone e
microfone** num microfone USB, webcam ou headset, cuja saída é a do fone;
**Só som, sem microfone**; **Só microfone, nada toca**; **Caixas 5.1** e **Caixas
7.1**; **Saída digital estéreo** e **Surround 5.1 para receiver**; numa
saída de vídeo, **Estéreo** e **Surround 5.1**, e **Estéreo, saída 2** na
segunda saída da placa. Um modo sem nome conhecido mostra o nome técnico. Os
modos digitais que o sistema inventa para microfones USB, webcams e
headsets, que não têm conector digital, não aparecem. Um modo que a placa
não pode usar agora aparece apagado na lista, com "(indisponível)", e não
pode ser escolhido.

- Num Bluetooth, uma linha embaixo do modo diz o que ele custa: "Melhor
  som, sem microfone" em Só para ouvir, e "Para chamadas; o som perde
  qualidade" em Ouvir e falar.
- Quando o modo em uso não tem microfone e nenhum outro aparelho tem, o
  cartão avisa "Este modo não tem microfone: sua voz não chega às
  chamadas." e oferece o modo com microfone ("Usar Som e microfone"). Só
  um cartão avisa, e uma placa com fio vem antes do fone Bluetooth, cujo
  microfone piora a música.
- Se o modo em uso ficou indisponível, o cartão avisa: "Este modo não está
  disponível agora. Ligue a TV ou o receiver e confira o cabo HDMI." Num
  Bluetooth o aviso manda conectar o fone de novo, e nas outras placas
  conferir o cabo; nos dois casos, ou escolher outro modo.
- Numa TV ou monitor com saída, **Formatos do aparelho e teste das
  caixas, em Saídas de som** abre Mais configurações daquela saída.
- Num Bluetooth, **Qualidade do som sem fio (codec)** escolhe entre os codecs que o fone
  aceita no modo em uso, cada um com o que faz embaixo do nome ("Padrão:
  funciona com todos os fones", "Voz em chamadas, boa"); o Opus, que só
  funciona entre dois computadores com PipeWire, não aparece, e **Ligar o
  microfone do fone sozinho** (`bluetooth.autoswitch-to-headset-profile`,
  do WirePlumber) passa o fone
  para Ouvir e falar "Quando um programa pedir". A chave é uma só: com
  mais de um fone Bluetooth, cada cartão a mostra e a linha diz "em todos
  os fones Bluetooth". Sem um fone Bluetooth com microfone conectado, ela
  não aparece.

O último cartão, **Conectar um fone Bluetooth…**, "Abre o Bluetooth do
sistema": o módulo Bluetooth do Plasma, o Blueman ou o painel do GNOME, o
primeiro que estiver instalado. Sem nenhum deles, o cartão não aparece.

Sem placa de som e sem Bluetooth, a página mostra **Nenhum dispositivo de
som**, "O computador não encontrou placa de som, caixa nem fone. Conecte
caixas, fones ou um fone Bluetooth.", com o mesmo botão do Bluetooth.

Embaixo dos cartões, **Todas as saídas em mono**
(`node.features.audio.mono`, do WirePlumber) faz os dois lados tocarem o
mesmo som, útil para quem ouve de um ouvido só.

## Os filtros do microfone

O filtro de microfone limpa a voz antes que qualquer programa a grave. Ele
aparece em dois lugares: em [Falar](#falar), com os filtros que o microfone
em uso toca, e no ⌄ de cada microfone, em Microfones, com o volume para a
sua voz, **Ouvir o microfone** e os filtros só daquele microfone. Os
ajustes ficam em `~/.config/biglinux-microphone`, os mesmos que o applet
da bandeja e o `biglinux-microphone-cli` mudam.

### O ⌄ de cada microfone

Depois do conector, o ⌄ de um microfone tem:

- **Volume para sua voz**, que diz se o volume já foi ajustado para a sua
  voz ("Ajustado para sua voz" ou "Ainda não ajustado: faça uma medição
  para este microfone"), com **Ajustar volume**. Com o microfone no mudo, o
  botão fica indisponível.
- **Seguir minha voz**, depois de uma medição: o volume sobe e desce com a
  sua voz, entre **Volume mínimo (%)** e **Volume máximo (%)**, de 0 a
  300 %. Ao ligar, os limites começam 20 pontos abaixo e acima do volume
  atual; **Aplicar limites de volume** grava os que você mudar. Só o
  microfone em uso é seguido: num outro, a linha diz "enquanto está em
  uso". Antes de uma medição, ela diz "Ajuste o volume primeiro".
- **Ouvir o microfone**, que toca o microfone 2 s depois na saída em uso,
  para você ouvir como ele soa. Use fones de ouvido: nas caixas, o som
  volta para o microfone. Ele para quando você o desliga, quando o
  microfone sai ou quando a janela fecha; se parar sozinho, a linha diz
  por quê ("Parou: …").
- **Filtros deste microfone**: **Filtro de ruído**, **Qualidade** (Leve,
  Alta qualidade ou Só a minha voz, que pergunta e grava a voz como em
  [Falar](#só-a-minha-voz)), **Intensidade** e **Mais filtros**, com o
  **Igualar voz alta e baixa**, o **Suavizar o chiado do S** e o **Equalizador** com
  **Ajustar o equalizador**. O microfone segue os filtros de todos os
  microfones até você mudar um filtro aqui: a mudança dá a ele filtros
  próprios, que partem dos de todos, e Falar passa a mudar os dele. A linha diz qual vale ("Segue os filtros de todos os microfones"
  ou "Configurações próprias deste microfone"), e **Voltar ao padrão** faz o
  microfone seguir os de todos de novo. Uma nota diz quando o microfone
  grava de outro jeito: "Os filtros rodam depois do cancelamento de eco",
  "Grava sem filtros" ou a falha que o deixou sem filtros. Num microfone
  que os filtros não alcançam, como um num modo pro-audio, a linha diz
  "Os filtros do BigSound não chegam a este microfone".

### Ajustar volume

**Ajustar volume** mede a sua voz e acerta o volume daquele microfone.
Clique em **Começar** e continue falando, na altura e na distância de
sempre, até a barra encher: ela só avança enquanto você fala, e enche com 3
segundos de voz. Durante a medição o filtro de ruído fica em 100 % e o
detector de voz ligado, para que só a sua voz conte; no fim o microfone
volta aos seus ajustes. Aparece então "Seu microfone está ajustado", com
**Pronto** e **Ajustar de novo**. Se a medição não ouviu uma voz,
aparece "Não foi possível ajustar o microfone", com o motivo e **Tentar de
novo**. **Cancelar**, ou fechar o diálogo, interrompe a medição e devolve o
volume e os ajustes de antes.
