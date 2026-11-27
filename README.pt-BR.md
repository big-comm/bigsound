# BigSound

Som mais cheio e mais claro em qualquer caixa de som ou fone de ouvido no BigLinux, e um microfone sem ruído, sem trocar de saída.

[English](README.md)

![Janela do BigSound no Início: Tudo certo com o som, o cartão de Ouvir com os alto-falantes, o medidor e Melhorar o som, o cartão de Falar com o microfone interno e Tirar ruído de fundo, e Algo errado com o som?](assets/screenshots/home-light.png)

- Grave que caixas pequenas conseguem tocar e agudos mais nítidos, ajustados
  ao tipo de aparelho: notebook, fone de ouvido, Bluetooth, TV ou caixas de
  som.
- No fone de ouvido, o som vem de duas caixas à sua frente, e não de dentro
  da sua cabeça.
- Volume por igual entre músicas, vídeos e chamadas, sem distorcer.
- O microfone sem ruído de fundo nem eco antes que qualquer programa grave a
  voz, e a voz de uma aula ou chamada sem ruído, só naquele programa.
- O volume e a saída de cada programa, os dispositivos e um guia para quando
  o som falha, numa janela só.

O BigSound processa o som dentro do dispositivo que você escolhe no menu de
som do sistema. Ele não cria nenhuma outra saída: navegadores, reprodutores,
jogos e chamadas passam por ele sem nenhuma configuração.

## Instalar

```sh
sudo pacman -S bigsound
```

O pacote ativa os serviços do BigSound para todos os usuários, e o som passa
a ser processado a partir do próximo login. Para começar agora, sem sair da
sessão:

```sh
systemctl --user daemon-reload
systemctl --user start bigsound-faults.path
systemctl --user restart wireplumber.service
```

Requisitos: PipeWire 1.6.10 ou mais novo, WirePlumber 0.5.18, GTK 4.24,
libadwaita 1.10, libmysofa, FFTW e os modelos de redução de ruído do
`speech-enhancement-native`; o pacote instala o que faltar. O
`voxlock-native`, opcional, acrescenta **Só a minha voz** ao microfone.

O pacote `bigsound` substitui o `biglinux-noise-reduction-pipewire` e o
`biglinux-microphone`: o filtro de ruído do microfone vem junto, com as
configurações que já estão em `~/.config/biglinux-microphone`.

Para compilar e instalar a partir do código, veja o
[CONTRIBUTING.md](CONTRIBUTING.md#build-and-install-from-source).

## Usar

1. Use o som como sempre. Com o processamento ligado, que é o padrão, o
   dispositivo em uso já toca pelo BigSound.
2. Abra o **BigSound** no menu de programas. Quando algo impede o som de
   tocar, como um dispositivo no mudo, o volume em 0 % ou o serviço de som
   parado, o **Início** diz o motivo no alto e oferece o botão que resolve;
   com tudo certo, a barra lateral diz "Tudo certo".
3. Troque de caixa de som ou de fone no menu de som do sistema, ou pelo nome
   do dispositivo no Início (**Trocar onde o som toca**). O BigSound aplica
   na hora o perfil do novo dispositivo.
4. Em **Ouvir**, ajuste o resultado, o equalizador e a correção do seu fone,
   e guarde tudo com **Salvar como perfil…** no menu principal.
5. Em **Falar**, escolha o microfone e o filtro de ruído, **Leve** ou
   **Alta qualidade**, ou ligue **Só a minha voz**, que grava a sua voz uma
   vez e deixa passar só ela.
6. Em **Programas**, mude o volume e o dispositivo de cada programa, e ligue
   **Voz mais clara** para limpar a voz de um programa ou aba.
7. Em **Dispositivos**, veja as placas de som e os fones Bluetooth, com seus
   modos e codecs.

Para gravar ou transmitir com um dispositivo, escolha **Som original (sem
melhorias)** em **Otimizado para**, em Ouvir: o BigSound deixa o som desse
dispositivo como está, sem atraso. Para ouvir sem processamento, desligue
**Melhorar o som**.

| Atalho | Abre |
|---|---|
| `Ctrl+1` | Ouvir |
| `Ctrl+2` | Falar |
| `Ctrl+3` | Programas |
| `Ctrl+4` | Dispositivos |
| `F10` | o menu principal |
| `Esc` ou `Alt+←` | a página anterior, a partir de uma subpágina |

O processamento, os perfis e a voz também podem ser controlados pelo
terminal:

```sh
bigsound status
bigsound disable
bigsound enable
bigsound profile list
bigsound profile apply Headphones
bigsound profile auto
bigsound voice status
```

`bigsound --help` lista os outros comandos, e a
[referência da linha de comando](docs/user/pt-BR/command-line.md) explica
cada um. O filtro do microfone tem a sua: `biglinux-microphone-cli help`. O
applet **Filtro de ruído**, na bandeja do sistema do Plasma, liga e desliga
o filtro do microfone sem abrir a janela.

Os guias descrevem cada parte em detalhe:

- [A janela, página por página](docs/user/pt-BR/window.md)
- [Perfis](docs/user/pt-BR/profiles.md): otimização por dispositivo,
  profundidade, modelo de cabeça, arquivos SOFA e seus próprios perfis
- [Voz mais clara](docs/user/pt-BR/clearer-voice.md)
- [Diagnóstico](docs/user/pt-BR/troubleshooting.md): quando o som falha
- [O filtro do microfone](docs/microphone/README.md), por dentro

## Ajuda

Quando o som falha, abra **O que está acontecendo?…** no menu principal (☰)
ou **Algo errado com o som?** no Início: escolha o que você percebe e veja o
que fazer. **Copiar para um assistente de IA** prepara um resumo do sistema,
sem dados pessoais, para colar num site de IA. O
[guia de diagnóstico](docs/user/pt-BR/troubleshooting.md) explica cada caso.

Para relatar um problema, abra uma issue em
<https://github.com/big-comm/bigsound/issues> com o texto do **Relatório
para o suporte…**, no menu principal, ou com a saída destes comandos:

```sh
bigsound doctor
biglinux-microphone-cli doctor
journalctl --user -u bigsound-sync -u bigsound-faults -u 'biglinux-microphone*' -n 50
```

## Contribuir

Correções e melhorias são bem-vindas como pull requests. O
[CONTRIBUTING.md](CONTRIBUTING.md) explica como compilar, validar e enviar
uma mudança, e o [índice da documentação](docs/README.md) leva à arquitetura
e ao processamento de cada módulo.

## Licença

O código é GPL-3.0-or-later; veja [LICENSE](LICENSE). As respostas ao
impulso do SADIE II em `data/hrir/` são Apache-2.0; veja
[data/hrir/NOTICE](data/hrir/NOTICE). Os contratos dos modelos que o filtro
do microfone portou são MIT; veja
[crates/biglinux-microphone/LICENSE-MIT](crates/biglinux-microphone/LICENSE-MIT).
