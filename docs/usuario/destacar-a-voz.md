# Destacar a voz

**Voz**, na faixa de um programa em **Programas**, tira o ruído de fundo das
vozes só naquele programa ou aba do navegador: uma aula, uma chamada, um
podcast. O restante do som toca como está.

## O que precisa estar instalado

O filtro é o do aplicativo de microfone do BigLinux:

```sh
sudo pacman -S biglinux-noise-reduction-pipewire
```

Sem ele, ou com uma versão sem o filtro de saída, uma faixa no topo de
**Programas** diz o que falta, com **Instalar** quando há uma loja de
aplicativos. Até lá, os botões **Voz** ficam indisponíveis.

## Um som ou um programa inteiro

Ligada, **Voz** fica preenchida na cor de destaque e vale para aquele som
enquanto ele toca. As outras abas do mesmo navegador continuam como estão.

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

O filtro só roda enquanto toca um som escolhido ou um programa lembrado, e
desliga 5 segundos depois do último. Assim, trocar de faixa não o reinicia.

Ao ligar, ele leva cerca de um segundo para começar, e o som escolhido toca
sem limpeza até lá. Se o filtro para, por uma falha ou uma atualização do
aplicativo de microfone, o som volta ao dispositivo de saída, sem limpeza,
até o filtro voltar.

## Pelo terminal

```sh
bigsound voice status
bigsound voice on 812
bigsound voice off 812
bigsound voice remember firefox
bigsound voice forget firefox
bigsound voice set intensity 60
```

- `voice status` mostra o filtro, o que está tocando, com o número de cada
  som, e os programas lembrados.
- `voice on` e `voice off` ligam e desligam a limpeza de um som pelo número.
- `voice remember` e `voice forget` lembram e esquecem um programa pelo nome
  do executável (`application.process.binary`), como `voice status` o
  mostra.
- `voice set` aceita `model dfn3|dpdfnet`, `intensity 0..100` e
  `channels stereo|mono`.
