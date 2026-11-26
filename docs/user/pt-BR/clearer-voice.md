# Voz mais clara

**Voz mais clara**, no cartão de um programa em **Programas**, tira
o ruído de fundo das vozes só naquele programa ou aba do navegador: uma
aula, uma chamada, um podcast. O restante do som toca como está.

## Quando o filtro não pode rodar

O filtro usa os mesmos modelos que tiram o ruído do microfone, e roda
mesmo com os filtros do microfone desligados. Quando ele não pode rodar,
uma faixa no topo de **Programas** diz por quê: se um módulo do filtro
falhou, com o botão **Tentar de novo**; se o filtro não iniciou, ou o
WirePlumber não carregou a configuração do BigSound, com o botão
**Reiniciar o serviço de som**. Em todos os casos as escolhas ficam guardadas,
e os sons escolhidos tocam sem limpeza no dispositivo em uso até o filtro
voltar.

## Um som ou um programa inteiro

Ligado, o botão **Voz mais clara** vale para aquele som enquanto ele toca e
a janela do BigSound está aberta. As outras abas do mesmo navegador
continuam como estão. Fechar a janela desfaz as escolhas por som.

Com ele ligado aparece a chave **Ligar sempre neste programa**, que lembra o
programa; num navegador, ela vale para todas as abas. Todos os sons dele
passam pelo filtro, agora e sempre que ele tocar, inclusive depois de
reiniciar o computador. Desligar a chave esquece o programa. Ela fica
disponível enquanto a voz está mais clara ou o programa está lembrado. Os
programas lembrados ficam em `~/.config/bigsound/voice-programs.json`.

Com a voz mais clara, o programa toca pelo filtro na saída em uso, e
**Tocando em** fica indisponível até você desligar o botão; o cartão diz
"Com a voz mais clara, toca na saída em uso".

## Ajustes do filtro

Enquanto algum programa usa o filtro, o cartão **Voz mais clara**, depois
dos cartões de Tocando, diz quais programas e mostra os ajustes do filtro,
que valem para todos eles:

- **Qualidade**: Leve (modelo DFN3) ou Alta qualidade (DPDFNet).
- **Intensidade**: de 0 a 100 %.
- **Juntar os dois lados**: o filtro trabalha em mono, com metade do
  processamento, ou em estéreo.

O filtro de microfone guarda esses ajustes em
`~/.config/biglinux-microphone`, separados dos ajustes do microfone. A voz
do microfone se ajusta em [Falar](window.md#falar).

## Quando o filtro roda

O filtro fica ligado enquanto algum programa é lembrado, em qualquer
ambiente gráfico e depois de reiniciar o computador, e enquanto algum som
escolhido na janela toca. Ele desliga quando você esquece o último programa
e não há som escolhido, quando o último som escolhido acaba, ou quando você
fecha a janela sem programa lembrado. O WirePlumber, que já cuida do som,
carrega e descarrega o filtro sozinho: nenhum serviço do BigSound fica
rodando para isso.

Ao ligar, ele leva cerca de um segundo para começar, e o som escolhido toca
sem limpeza até lá. Mudar um ajuste recarrega o filtro sem tirar os sons
dele. Se o filtro para, por uma falha, o som volta ao dispositivo de saída,
sem limpeza, até o filtro voltar.

## Pelo terminal

```sh
bigsound voice status
bigsound voice remember firefox
bigsound voice forget firefox
bigsound voice set intensity 60
```

- `voice status` mostra o filtro e os ajustes dele, o que está tocando, com
  o número de cada som, e os programas lembrados.
- `voice remember` e `voice forget` lembram e esquecem um programa pelo nome
  do executável (`application.process.binary`), como `voice status` o
  mostra; o WirePlumber liga ou desliga o filtro em seguida.
- Um som só, uma aba, se escolhe na janela.
- `voice set` aceita `model dfn3|dpdfnet`, `intensity 0..100` e
  `channels stereo|mono`.
