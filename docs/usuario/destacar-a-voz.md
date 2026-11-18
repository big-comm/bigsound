# Destacar a voz

**Voz**, na faixa de um programa em **Programas**, tira o ruído de fundo das
vozes só naquele programa ou aba do navegador: uma aula, uma chamada, um
podcast. O restante do som toca como está.

## O que precisa estar instalado

O filtro é o mesmo que tira o ruído do microfone e vem no pacote `bigsound`.
Sem o comando dele, `biglinux-microphone-cli`, ou com uma versão sem o filtro
de saída, uma faixa no topo de **Programas** diz o que falta, com
**Instalar** quando há uma loja de aplicativos. Até lá, os botões **Voz** ficam indisponíveis; um programa
lembrado continua lembrado e passa pelo filtro quando ele for instalado. Se
o filtro falha, a faixa diz isso, com o que ele respondeu e o botão
**Tentar de novo**.

## Um som ou um programa inteiro

Ligada, **Voz** fica preenchida na cor de destaque e vale para aquele som
enquanto ele toca e a janela do BigSound está aberta. As outras abas do
mesmo navegador continuam como estão. Fechar a janela desfaz as escolhas
por som.

A marca embaixo da faixa ("Sempre destacar a voz no Spotify", "Sempre
destacar a voz em todas as abas do Chromium") lembra o programa. Todos os sons dele passam pelo filtro, agora e
sempre que ele tocar, inclusive depois de reiniciar o computador. Desmarcar
esquece o programa. Os programas lembrados ficam em
`~/.config/bigsound/voice-programs.json`.

Com **Voz** ligada, o programa toca pelo filtro no dispositivo em uso, e o
botão de saída fica indisponível até você desligá-la; a faixa diz "Com a
voz destacada, toca no aparelho em uso".

## Ajustes do filtro

Enquanto algum programa usa o filtro, o grupo **Destacar a voz** mostra os
ajustes dele, que valem para todos os programas:

- **Qualidade**: Econômica (modelo DFN3) ou Máxima (DPDFNet).
- **Juntar os dois lados**: o filtro trabalha em mono, com metade do
  processamento, ou em estéreo.
- **Intensidade**: de 0 a 100 %.

O aplicativo de microfone guarda esses ajustes, separados dos ajustes do
microfone. A voz do microfone se ajusta no próprio aplicativo de microfone.

## Quando o filtro roda

O filtro fica ligado enquanto algum programa é lembrado, em qualquer
ambiente gráfico e depois de reiniciar o computador, e enquanto algum som
escolhido na janela toca. Ele desliga quando você esquece o último programa
e não há som escolhido, quando o último som escolhido acaba, ou quando você
fecha a janela sem programa lembrado. Nenhum serviço do BigSound fica
rodando para isso: quem muda a escolha liga ou desliga o filtro.

Ao ligar, ele leva cerca de um segundo para começar, e o som escolhido toca
sem limpeza até lá. Se o filtro para, por uma falha ou uma atualização do
aplicativo de microfone, o som volta ao dispositivo de saída, sem limpeza,
até o filtro voltar.

## Pelo terminal

```sh
bigsound voice status
bigsound voice remember firefox
bigsound voice forget firefox
bigsound voice set intensity 60
```

- `voice status` mostra o filtro, o que está tocando, com o número de cada
  som, e os programas lembrados.
- `voice remember` e `voice forget` lembram e esquecem um programa pelo nome
  do executável (`application.process.binary`), como `voice status` o
  mostra, e ligam ou desligam o filtro no mesmo comando. Sem o aplicativo de
  microfone, `voice remember` lembra o programa, diz que o filtro precisa
  do aplicativo e sai com 1.
- Um som só, uma aba, se escolhe na janela.
- `voice set` aceita `model dfn3|dpdfnet`, `intensity 0..100` e
  `channels stereo|mono`.
