# Processamento

O que cada módulo da cadeia faz com o som, na ordem em que o som passa por
eles. O cabeçalho do código de cada módulo explica o algoritmo; este
documento diz o que se ouve e quais números importam ao ajustar.

| Módulo | O que faz | Algoritmo |
|---|---|---|
| BigBass | Grave sintético: 2º, 3º e 4º harmônicos que seguem o nível da banda grave, para alto-falantes que não reproduzem a fundamental | [big-bass](../crates/big-bass/src/lib.rs) |
| BigClarity | Realce de agudos pelo 2º harmônico, com a banda limitada para não gerar aliasing | [big-clarity](../crates/big-clarity/src/lib.rs) |
| BigSpace | Largura estéreo Mid/Side acima de uma frequência de corte, com o grave no centro | [big-space](../crates/big-space/src/lib.rs) |
| BigCross | Crossfeed de 1ª ordem para fones, com a soma mono plana | [big-cross](../crates/big-cross/src/lib.rs) |
| HRTF | Duas caixas à frente ouvidas pelos fones, com as respostas da SADIE II (KU100 ou KEMAR) ou de um arquivo SOFA, misturadas ao som direto | convolver, delay e mixer do PipeWire, [VALIDATION.md](VALIDATION.md#hrtf-impulse-responses) |
| BigEq | Equalizador de seis faixas, ±12 dB | [big-eq](../crates/big-eq/src/lib.rs) |
| BigLoud | Compressor estéreo e limitador de true peak | [big-loud](../crates/big-loud/src/lib.rs) |

Compare efeitos em volume moderado e com a mesma loudness: um som mais alto
parece melhor mesmo quando não é.

## Mudanças sem clique

Os controles dos seis módulos mudam em rampas de 20 ms, sem cliques. A
recuperação do limitador muda só a velocidade com que o ganho volta, a
partir do ganho atual, então o ganho nunca salta.

O mixer embutido do PipeWire, que escolhe o modo e a quantidade da HRTF,
troca os ganhos de uma vez. Por isso o script do WirePlumber passa de um modo de
profundidade a outro em 16 passos, e muda a quantidade em um passo para cada
1/16 de ganho que ela move: arrastar a quantidade muda os ganhos aos poucos,
e um salto de 0 a 1 leva os 16 passos. Mudar o ângulo ou a altura das caixas
carrega o grafo de novo, com outros arquivos, e o som pausa por um instante.

## Grave e agudos

BigBass e BigClarity criam os harmônicos com polinômios de Chebyshev sobre a
banda normalizada pelo seu pico. O resultado são harmônicos limpos, sem a
intermodulação de um saturador. O BigClarity limita a banda a um quarto da
taxa de amostragem, então o 2º harmônico não sofre aliasing.

## Largura e crossfeed

Os perfis incluídos usam largura de até 1,5. Acima de 1, um som panoramizado
todo para um lado sai com a fase invertida no outro canal; compare material
assim antes de aumentar a largura.

O atraso do crossfeed (0 a 300 µs) se soma ao atraso do próprio filtro de
sombra da cabeça. A profundidade Suave é o crossfeed com quantidade 0,4,
corte em 720 Hz e 69 µs. Crossfeed não é decodificação surround nem
rastreamento da cabeça.

## Espacialização (HRTF)

A espacialização simula duas caixas à frente com as respostas medidas numa
cabeça artificial do banco SADIE II: a Neumann KU100 ou a KEMAR
(Universidade de York, Apache-2.0; veja [data/hrir/NOTICE](../data/hrir/NOTICE)).

O modo (`bighrtf:mode`) escolhe a voz das caixas:

- **Natural** equaliza o centro para soar neutro.
- **Intensa** equaliza o centro (L=R) e o lateral (L−R) para o timbre de
  referência para fones: grave mono e encorpado, médios recuados em 700 Hz a
  1 kHz, presença e brilho realçados.

O ângulo das caixas (`bighrtf:azimuth`) vai de 15° a 90° para cada lado da
frente, de 5 em 5 graus e mais 47°, o ângulo em que a Intensa foi afinada. A
altura (`bighrtf:elevation`) é −15°, 0°, 15° ou 30°: são as alturas que a
SADIE II mediu entre −20° e 40°, então nenhuma resposta é interpolada. Um
valor fora da grade vai para o ponto mais próximo. Não há caixas atrás da
cabeça. Cada cabeça tem as duas vozes em cada um dos 68 ângulos, gerados por
`scripts/make-hrir.py`; para um arquivo SOFA, o BigSound gera a mesma grade
ao carregá-lo. As vozes corrigem o timbre de cada ângulo: a Intensa leva
centro e lateral às mesmas curvas em todos, então mudar o ângulo mexe mais na
largura do que no timbre, e boa parte da pista de altura, que mora no
timbre, some nas duas vozes.

A quantidade (`bighrtf:amount`, 0 a 1) mistura o som direto com o das caixas
virtuais: 0 é só o som direto, 1 só a HRTF; o padrão é 0,5, metade de cada. Somar duas versões do mesmo som com atrasos diferentes cria um
filtro pente, com vales fundos. Por isso o som direto passa por um atraso de
99 amostras a 48 kHz (2,07 ms), e cada conjunto de respostas foi deslocado
para que esse atraso seja o que menos cancela na mistura: com o centro, a
25 %, 50 % e 75 % de HRTF, o que a mistura perde para a soma das potências
das duas partes, em 1/3 de oitava de 100 Hz a 10 kHz. Os ganhos da mistura
seguem a quantidade (1 − q para o direto, q para a HRTF) e são escalados
para que a loudness, medida com ruído rosa, vá em linha reta, em dB, da do
som direto à da HRTF; uma mistura simples ficaria até 1,7 dB abaixo das
duas pontas. A escala usa a potência média dos conjuntos de cada voz.

Medido nos 272 conjuntos que vêm com o BigSound, a 25 %, 50 % e 75 %: a
loudness fica entre a das pontas, com folga de 0,3 dB na Natural (a escala é
a média, e cada conjunto difere um pouco dela) e nenhuma na Intensa; o pior
cancelamento da mistura, com o centro, é de 3,3 dB, e nunca passa o que o
próprio conjunto já cancela entre a caixa do mesmo lado e a do outro. Sem o
atraso, a mistura cancelaria até 11 dB além disso. Numa placa a 44,1 kHz o
atraso cai, pela conta, em 91 amostras, 0,04 amostra longe de onde o
convolver põe o conjunto reamostrado.

Os botões de profundidade são atalhos: Natural põe a voz Natural a 30°,
Intensa põe a voz Intensa a 47°; os dois mantêm a altura e, se a quantidade
estava em 0, a põem em 1. Desligado e Suave desligam a HRTF sem mexer no
ângulo nem na quantidade.

O perfil Headphones usa o modo Intensa com o equalizador na curva de
referência, e desliga o grave sintético, o realce de agudos, o crossfeed e a
compressão. O limitador continua como proteção, com teto de 0 dBTP e
recuperação de 10 ms. Os outros perfis de dispositivo também usam Intensa,
com o equalizador plano; Studio Reference deixa a espacialização desligada.
Todos os perfis incluídos usam metade de HRTF e metade de som direto
(quantidade 0,5), a 47° e na altura 0°. Um preset salvo antes desses
controles toca como tocava: Natural a 30°, Intensa a 47°, na altura 0° e
com a HRTF inteira.

Como as respostas foram geradas, e quanto elas se aproximam das medidas de
referência, está em [VALIDATION.md](VALIDATION.md#hrtf-impulse-responses).

## Correção do fone e da audição

Entre o BigEq e o BigLoud, cada saída tem um corretor por canal, com um
pré-ganho e até 16 faixas, cada uma desligada, em sino, em prateleira de
graves ou de agudos, com a própria frequência, Q e ganho, nos filtros do
livro de receitas (RBJ) que o BigEq usa. A correção do fone, importada de
um arquivo do Equalizer APO, toca igual nos dois canais, nas primeiras
faixas; o ajuste à audição põe um sino de uma oitava em cada tom do teste,
em cada ouvido o seu, nas seis faixas seguintes, e os pré-ganhos somam.

Uma faixa que muda de forma desce a 0 dB, onde não muda o som, troca de
forma ali e sobe ao novo ganho, então importar, trocar ou tirar uma
correção não estala. Sem correção, o corretor deixa o som passar intacto,
amostra por amostra, sem rodar filtro. Com 10 faixas ele custa cerca de
30 ns por amostra em cada canal ([medida](VALIDATION.md#cost-of-processing-in-the-device)).

O ajuste à audição sobe cada faixa de cada ouvido metade da distância
entre o limiar daquele tom e o melhor limiar do mesmo ouvido, até 6 dB.
Sinos vizinhos se somam, então o ponto mais alto da curva pode passar do
maior ganho: o pré-ganho dos dois ouvidos desce o quanto a curva do ouvido
mais corrigido sobe no ponto mais alto, medido de 20 Hz a 20 kHz, e o
equilíbrio entre os ouvidos fica como estava.

Com a correção do fone tocando, o perfil toca sem a curva do próprio
equalizador nessa saída; o ajuste à audição não mexe nela.

## Volume e proteção (BigLoud)

O compressor sobe a loudness: aperta os picos e compensa o ganho
(makeup). O ganho de compensação fica inteiro com o nível RMS acima de
−40 dBFS e some abaixo de −50 dBFS, numa transição suave entre os dois.
Assim, silêncio, ruído de sala e chiado não sobem com ele.

O limitador olha 1,5 ms adiante e detecta os picos entre amostras com
sobreamostragem 4× (BS.1770-4). A saída fica no teto, com tolerância de
0,1 dB, e o limitador acrescenta cerca de 1,6 ms de latência (77 amostras a
48 kHz).

A recuperação do limitador (5 a 200 ms) é o tempo que o ganho leva para
voltar depois de um pico. Mais curta, a música soa mais densa e alta, com os
instrumentos baixos mais à frente; mais longa, soa mais limpa. Os perfis
usam 10 ms; um limitador que trabalha sobre grave forte pede uns 25 ms para
não distorcer o grave.

Com o limitador desligado, como no perfil Studio Reference, o som só é
atrasado, e passa de 0 dBFS quando a fonte passa.

## Som original

O Som original não passa o som por módulo nenhum: o dispositivo fica sem a
cadeia, e o que o programa toca chega à placa amostra por amostra, sem
atraso. Num dispositivo Bluetooth fica só o BigLoud, com o compressor em
1:1 e o limitador ligado em −1,5 dBTP; ele acrescenta os 1,6 ms do
limitador e nada mais. Os controles não se aplicam enquanto o dispositivo
está em Som original.

| Perfil | Atraso que o BigSound acrescenta, a 48 kHz |
|---|---|
| Som original | nenhum |
| Som original no Bluetooth | 77 amostras, 1,6 ms (o limitador) |
| Studio Reference e os outros perfis | 176 amostras, 3,7 ms (o som direto da HRTF e o limitador) |

Entrar ou sair do Som original tira ou põe a cadeia no conversor do
dispositivo, e o som para por cerca de um décimo de segundo
([medida](VALIDATION.md#som-original)).
