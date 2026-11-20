# BigSound

Som mais cheio e mais claro em qualquer alto-falante ou fone do BigLinux, sem trocar de saída.

![Janela do BigSound na página Programas: um jogo, um rádio com a capa e a faixa que toca, Sons do sistema e um gravador ouvindo o microfone](assets/screenshots/programs-light.png)

- Grave presente em alto-falantes pequenos e agudos mais nítidos, ajustados ao
  tipo de dispositivo: notebook, fones, Bluetooth, TV ou caixas de som.
- Nos fones, o som vem de duas caixas à sua frente, e não de dentro da cabeça.
- Volume uniforme entre músicas, vídeos e chamadas, sem estourar.
- A voz de uma aula, chamada ou podcast sem o ruído de fundo, só naquele
  programa ou aba do navegador.
- Volume, saída e entrada de cada programa, e os perfis das placas de som,
  na mesma janela.
- O microfone sem ruído de fundo e sem eco, pelo **Filtrar ruídos** e pelo
  applet da bandeja do Plasma.

O BigSound processa o som dentro do dispositivo que você escolhe no menu de
som do sistema. Ele não cria outra saída: navegadores, players, jogos e
chamadas passam por ele sem nenhuma configuração.

## Instalação

```sh
sudo pacman -S bigsound
```

O pacote liga as unidades do BigSound para todos os usuários, e o som passa
a ser processado a partir do próximo login. Para começar agora, sem sair da
sessão:

```sh
systemctl --user daemon-reload
systemctl --user start bigsound-faults.path
systemctl --user restart wireplumber.service
```

Versões anteriores rodavam o serviço `bigsound-daemon`. A atualização o
desliga para todos os usuários, mas numa sessão aberta durante ela o
serviço antigo continua rodando até o logout; para pará-lo antes, rode
`systemctl --user stop bigsound-daemon.service` antes dos comandos acima.

Requisitos: PipeWire 1.6.10 ou mais novo, WirePlumber 0.5.18, GTK 4.22,
libadwaita 1.9, libmysofa, FFTW, Python com PyGObject e os modelos de
redução de ruído do `speech-enhancement-native`; o pacote instala o que
faltar.

O pacote `bigsound` substitui o `biglinux-noise-reduction-pipewire`: o filtro
de ruído do microfone vem nele, com os ajustes que já estavam em
`~/.config/biglinux-microphone`.

Para compilar e instalar a partir do código, veja
[CONTRIBUTING.md](CONTRIBUTING.md#compilar-e-instalar-a-partir-do-código).

## Uso

1. Use o som normalmente. Com o processamento ligado, o padrão, o dispositivo
   em uso já toca pelo BigSound.
2. Abra **BigSound** no menu de aplicativos. A página **Qualidade do som**
   mostra o dispositivo processado e para que ele está otimizado. Quando
   não há som por um motivo que o computador vê, como o aparelho no mudo
   ou o volume em 0 %, ela diz o motivo e oferece o botão que resolve.
3. Troque de alto-falante ou fone no menu de som do sistema, como sempre. O
   BigSound aplica o perfil do novo dispositivo na hora.
4. Ajuste o resultado em **Ajustes rápidos**, **Ajustes avançados** e
   **Equalizador**, e guarde-o com **Salvar como preset…** no menu principal.
5. Em **Programas**, mude o volume e o dispositivo de cada programa, e ligue
   **Voz** para limpar a voz de um programa ou aba.
6. Em **Saída**, **Entrada** e **Placas de som**, ajuste volumes por
   canal, conector, atraso, formatos, perfis e codecs. **Testar o som**, na
   saída em uso, toca um som curto e pergunta se você ouviu.

Para gravar ou transmitir com um aparelho, escolha **Som original (sem
ajustes)** em **Otimizado para**: o BigSound deixa o som daquele aparelho
como está, sem atraso.

Para ouvir sem processamento, desligue o interruptor no topo de
**Qualidade do som**. A cadeia sai de todos os dispositivos na hora,
com o som tocando; ligue de novo pelo mesmo interruptor.

| Atalho | Abre |
|---|---|
| `Ctrl+1` | Qualidade do som |
| `Ctrl+2` | Programas |
| `Ctrl+3` | Saída |
| `Ctrl+4` | Entrada |
| `Ctrl+5` | Placas de som |
| `F10` | o menu principal |
| `Esc` ou `Alt+←` | volta de uma subpágina |

O processamento, os perfis e a voz também se controlam pelo terminal:

```sh
bigsound status
bigsound disable
bigsound enable
bigsound profile list
bigsound profile apply Headphones
bigsound profile auto
bigsound set depth 1
bigsound voice status
```

`bigsound --help` lista os demais comandos, e a
[referência da linha de comando](docs/usuario/linha-de-comando.md) explica
cada um.

Os guias descrevem cada parte em detalhe:

- [A janela, página por página](docs/usuario/janela.md)
- [Perfis e presets](docs/usuario/perfis-e-presets.md): otimização por
  dispositivo, profundidade, modelo de cabeça, arquivos SOFA e presets
- [Destacar a voz](docs/usuario/destacar-a-voz.md)
- [Diagnóstico](docs/usuario/diagnostico.md): quando o som não é processado

## Microfone

O filtro de ruído do microfone limpa a voz antes que qualquer programa a
grave: redução de ruído por IA, cancelamento de eco, detector de voz,
equalizador e compressor. Ele também fornece o filtro de saída que o **Voz**
usa.

- Abra **Filtrar ruídos** no menu de aplicativos para ligar o filtro, escolher
  o microfone e ajustar cada etapa. O applet da bandeja do Plasma liga e
  desliga o filtro sem abrir a janela, e o **Abrir configurações…** dele
  abre o BigSound na página **Entrada**.
- No terminal, `biglinux-microphone-cli status` mostra o estado,
  `biglinux-microphone-cli doctor` faz o diagnóstico e
  `biglinux-microphone-cli help` lista os demais comandos.
- A unidade `biglinux-microphone.service` aplica os ajustes salvos a cada
  início do WirePlumber; o filtro só fica rodando enquanto alguma etapa está
  ligada.

A janela **Filtrar ruídos** é um programa Python à parte. Ela fica até a
página **Entrada** do BigSound cobrir cada uma das tarefas dela; o
`biglinux-microphone-cli` fica até a janela sair. A
[documentação do filtro](docs/microphone/README.md) descreve cada parte.

## Ajuda

Se o som não muda, ou a janela não lê as configurações do BigSound, siga o
[guia de diagnóstico](docs/usuario/diagnostico.md).

Para relatar um problema, abra uma issue em
<https://github.com/big-comm/bigsound/issues> com o modelo do dispositivo de
som e a saída destes dois comandos:

```sh
bigsound doctor
journalctl --user -u bigsound-sync -u bigsound-faults -n 50
```

Para um problema no microfone, inclua também a saída de
`biglinux-microphone-cli doctor` e de
`journalctl --user -u 'biglinux-microphone*' -n 50`.

## Contribuir

Correções e melhorias são bem-vindas por pull request. O
[CONTRIBUTING.md](CONTRIBUTING.md) explica como compilar, validar e enviar
uma alteração, e o [índice da documentação](docs/README.md) leva à
arquitetura e ao processamento de cada módulo.

## Licença

O código é GPL-3.0-or-later; veja [LICENSE](LICENSE). As respostas ao
impulso do banco SADIE II em `data/hrir/` são Apache-2.0; veja
[data/hrir/NOTICE](data/hrir/NOTICE). O módulo `subprocess` do filtro do
microfone, a cópia do `big_gtk_kit` na janela do microfone e os contratos de
modelo que o filtro portou são MIT; veja
[crates/biglinux-microphone/src/subprocess/LICENSE](crates/biglinux-microphone/src/subprocess/LICENSE),
[microphone/app/big_gtk_kit/LICENSE](microphone/app/big_gtk_kit/LICENSE) e
[crates/biglinux-microphone/LICENSE-MIT](crates/biglinux-microphone/LICENSE-MIT).
