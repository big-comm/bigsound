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
| HRTF | Duas caixas à frente ouvidas pelos fones, com as respostas da SADIE II (KU100 ou KEMAR) ou de um arquivo SOFA | convolver do PipeWire, [VALIDATION.md](VALIDATION.md#hrtf-impulse-responses) |
| BigEq | Equalizador de seis faixas, ±12 dB | [big-eq](../crates/big-eq/src/lib.rs) |
| BigLoud | Compressor estéreo e limitador de true peak | [big-loud](../crates/big-loud/src/lib.rs) |

Compare efeitos em volume moderado e com a mesma loudness: um som mais alto
parece melhor mesmo quando não é.

## Mudanças sem clique

Os controles dos seis módulos mudam em rampas de 20 ms, sem cliques. A
recuperação do limitador muda só a velocidade com que o ganho volta, a
partir do ganho atual, então o ganho nunca salta.

O mixer embutido do PipeWire, que escolhe o modo da HRTF, troca os ganhos de
uma vez. Por isso o serviço passa de um modo de profundidade a outro em 16
passos.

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

- **Natural** usa caixas a ±30°, com o centro equalizado para soar neutro.
- **Intensa** usa caixas a ±47° e equaliza o centro (L=R) e o lateral (L−R)
  para o timbre de referência para fones: grave mono e encorpado, médios
  recuados em 700 Hz a 1 kHz, presença e brilho realçados.

O perfil Headphones usa o modo Intensa com o equalizador na curva de
referência, e desliga o grave sintético, o realce de agudos, o crossfeed e a
compressão. O limitador continua como proteção, com teto de 0 dBTP e
recuperação de 10 ms. Os outros perfis de dispositivo também usam Intensa,
com o equalizador plano; Studio Reference deixa a espacialização desligada.

Como as respostas foram geradas, e quanto elas se aproximam das medidas de
referência, está em [VALIDATION.md](VALIDATION.md#hrtf-impulse-responses).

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
