# Contribuir com o BigSound

Este guia diz como compilar, validar e enviar uma alteração ao BigSound. A
[arquitetura](docs/arquitetura.md) explica como as partes se encaixam.

## Branches e pull requests

- Cada pessoa trabalha na sua branch `dev-<nome>`, como `dev-xathay` e
  `dev-bigbruno`.
- O trabalho chega a `main` por pull request. Não envie trabalho em
  andamento direto para `main`: é de `main` que sai o pacote estável.
- A CI roda a cada push em `main` e em `dev-*`, e em cada pull request para
  `main` (`.github/workflows/ci.yml`). Espere os dois jobs passarem antes do
  merge: a compilação com a validação completa, e a auditoria RustSec das
  dependências.

## Requisitos para compilar

- Rust 1.100 ou mais novo (o `rust-version` do `Cargo.toml`) e Cargo.
- clang: o bindgen gera as ligações do PipeWire com ele.
- gettext, pkgconf e git.
- As bibliotecas que o BigSound usa: PipeWire 1.6.10, WirePlumber 0.5.18,
  GTK 4.24, libadwaita 1.10, libmysofa e FFTW.
- Para os testes: Python com PyGObject e pytest, e o Node.js.

No BigLinux:

```sh
sudo pacman -S --needed rust clang gettext pkgconf git pipewire wireplumber gtk4 libadwaita libmysofa fftw \
    python-gobject python-pytest nodejs
```

## Validar uma alteração

```sh
./scripts/validate.sh
```

O script roda, nesta ordem:

1. `cargo fmt --check`, `scripts/kit_revision.py --check`, que exige uma
   só revisão do big-gtk-kit em cada manifesto e lockfile, e `cargo clippy`
   com `-D warnings`;
2. os testes de todo o workspace;
3. a compilação em release;
4. `scripts/test-ladspa.py`, que carrega os sete plugins pela ABI LADSPA;
5. `bigsound-qa`, a cadeia inteira sob carga por 30 s de áudio simulado
   (`BIGSOUND_STRESS_SECONDS` muda a duração);
6. `bash -n` e ShellCheck nos scripts e na receita do pacote;
7. `msgfmt --check` na tradução do BigSound e em cada catálogo do filtro de
   microfone, um por vez, `scripts/microphone/validate-translations.py`,
   que confere os catálogos revisados (`microphone/po/LINGUAS`) com o código,
   e os testes das ferramentas de `scripts/microphone` (pytest);
8. o lizard e o jscpd no código do filtro, quando estão instalados;
9. o teste do applet do Plasma (`node --test`);
10. `cargo audit --deny warnings` e `cargo deny check`, quando estão
    instalados.

As saídas ficam em `validation-output/`, ou na pasta de
`BIGSOUND_VALIDATION_DIR`.

Acrescente `BIGSOUND_TEST_SESSION=1` quando a alteração mexe nas unidades, na
linha de comando, nos plugins ou na configuração do WirePlumber:

```sh
BIGSOUND_TEST_SESSION=1 ./scripts/validate.sh
```

Assim o script roda também `scripts/test-session.py`,
`scripts/test-routing.py` e `scripts/test-capture.py`, que sobem
um PipeWire, um WirePlumber e um pipewire-pulse privados, com dispositivos
falsos. Eles não tocam no áudio da
sua sessão. A CI sempre roda com essa variável.

[docs/VALIDATION.md](docs/VALIDATION.md) descreve o que cada teste comprova,
o teste da janela (`scripts/test-gui.py`) e como repetir as medidas.

## Compilar e instalar a partir do código

Para instalar a sua cópia só no seu usuário, sem sudo:

```sh
./scripts/install.sh
```

O instalador compila o workspace e põe os plugins em `~/.local/lib/ladspa`,
o script do WirePlumber em `~/.local/share/wireplumber/scripts/bigsound/` e a
configuração em `~/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf`.

O PipeWire só carrega os plugins de um grafo de dispositivo a partir do seu
caminho LADSPA. Por isso o instalador acrescenta `~/.local/lib/ladspa` a ele
em `~/.config/environment.d/60-bigsound-ladspa.conf`. Ele instala e liga as
unidades `bigsound-sync.service` e `bigsound-faults.path` em
`~/.config/systemd/user` e mostra como reiniciar o PipeWire e o WirePlumber,
sem reiniciá-los.

A receita `pkgbuild/PKGBUILD` baixa o código de
`github.com/big-comm/bigsound`, e não da sua cópia: um `makepkg` em
`pkgbuild/` empacota o que já foi publicado. Para empacotar o último commit
da sua branch, gere uma cópia da receita que aponte para o seu checkout:

```sh
tmp=$(mktemp -d)
sed "s|^source=.*|source=(\"bigsound::git+file://$PWD#branch=$(git branch --show-current)\")|" \
    pkgbuild/PKGBUILD > "$tmp/PKGBUILD"
cp pkgbuild/bigsound.install "$tmp/"
(cd "$tmp" && makepkg -fsi)
```

O pacote só inclui o que está commitado. Depois de instalar, inicie o
processamento sem sair da sessão:

```sh
systemctl --user daemon-reload
systemctl --user start bigsound-faults.path
systemctl --user restart wireplumber.service
```

## Commits

Os commits seguem o estilo do histórico: um gitmoji, o tipo e um resumo no
imperativo, em inglês, com menos de 72 caracteres. Um commit traz uma
alteração lógica.

```text
✨ feat: hold the limiter at -1.5 dB on Bluetooth outputs
🐛 fix: apply the system volume once while processing
♻️ refactor: move BigLoud's lookahead limiter into its own module
📝 docs: describe SOFA head models and the port's fidelity
✅ test: load a SOFA head model in the session and GUI tests
```

Não acrescente trailers de coautoria gerados por assistentes de IA. O
histórico público nomeia as pessoas que mantêm a alteração e respondem por
ela, e `scripts/check-publication.py --history`, que a CI roda, recusa esses
trailers.

## Tradução

O código escreve as mensagens em inglês, e `crates/gtk-app/po/pt_BR.po`
guarda a tradução para o português do Brasil. Ao mudar ou acrescentar uma
mensagem na janela, atualize a entrada correspondente no `.po`; o
`validate.sh` confere o arquivo com `msgfmt --check`.

As palavras da tela seguem as do BigLinux, comuns ao bigdesktop, aos
reprodutores e aos conversores: a seção "Words on screen" de
`docs/reference/glossary.md`, no repositório do bigdesktop, com a lista de
cada idioma em `docs/reference/words-on-screen/`. Vale a palavra do dia a
dia com celular, TV e aparelho de som: "Mudo", "Configurações", "Perfil",
"Não foi possível…". Uma palavra que falta lá entra lá antes de chegar à
tela. Os termos só do BigSound:

| Conceito | Inglês | pt_BR | Regra |
|---|---|---|---|
| Perfil de uma placa no PipeWire | Sound card mode | Modo da placa de som | "Perfil" é o ajuste pronto de som |
| Ligar o processamento | Improve the sound | Melhorar o som | |
| O que o BigSound faz no som | Enhancements | Melhorias | "Processamento" só para o uso do processador e a latência |
| Tocar sem o processamento | Original sound (no enhancements) | Som original (sem melhorias) | |
| Profundidade das caixas virtuais | Enveloping sound | Som envolvente | |
| Modelo de cabeça das caixas virtuais | Depth simulation (HRTF) | Simulação de profundidade (HRTF) | |
| Arquivo SOFA | Your head measurements (SOFA) | Medições da sua cabeça (SOFA) | |
| Filtro de ruído do microfone | Remove background noise | Tirar ruído de fundo | Leve / Alta qualidade |
| VoxLock | Only my voice | Só a minha voz | Nunca ligado junto com Tirar ruído de fundo |
| Cancelamento de eco | Remove echo | Remover eco | "Remover" no sentido de tirar |
| Porta de voz do microfone | Silence when I'm not speaking | Silenciar quando não falo | "Silenciar" só aqui; o volume usa "Mudo" |

## Idioma da documentação

- Escreva o README da raiz em inglês: o gettext traduz o programa, não o
  README, e uma cópia traduzida se desatualiza. Ele aponta para os guias.
- Os guias em `docs/usuario/` são em português do Brasil, com acentos.
- `docs/VALIDATION.md` e os comentários do código são em inglês americano.
- A documentação descreve o comportamento atual. O histórico das mudanças
  fica nas mensagens de commit.

## Mapa dos crates

| Crate | Pasta | O que é dele |
|---|---|---|
| `big-bass` | `crates/big-bass` | BigBass, o grave sintético, e as peças de DSP que os outros módulos usam: filtros biquad, rampas de controle, detector de pico e o tipo `Control` (faixa e padrão de um controle) |
| `big-clarity` | `crates/big-clarity` | BigClarity, o realce de agudos pelo 2º harmônico |
| `big-space` | `crates/big-space` | BigSpace, a largura estéreo Mid/Side |
| `big-cross` | `crates/big-cross` | BigCross, o crossfeed para fones |
| `big-eq` | `crates/big-eq` | BigEq, o equalizador de seis faixas |
| `big-loud` | `crates/big-loud` | BigLoud, o compressor e o limitador de true peak |
| `big-deesser` | `crates/big-deesser` | BigDeEsser, o de-esser do microfone: comprime só a faixa de 5 a 9 kHz, a do chiado do S |
| `ladspa-wrapper` | `crates/ladspa-wrapper` | A ABI LADSPA comum aos plugins: descritor, portas e pontos de entrada que capturam falhas |
| `big-*-ladspa` | `crates/big-*-ladspa` | Um plugin LADSPA por módulo (`libbig_*.so`), que o grafo do dispositivo ou do microfone carrega |
| `bigsound-core` | `crates/core` | O estado do BigSound sem serviço: os arquivos em `~/.config/bigsound`, os perfis e presets (com os perfis incluídos em `data/profiles`), os ajustes por dispositivo, os controles e seus valores, cada mudança que a linha de comando e a janela fazem (`change`) e o estado que mostram (`state`), as entradas que vão para os metadados `bigsound-devices`, os modelos de cabeça e a leitura dos arquivos SOFA, com o processo filho confinado que monta um modelo, os arquivos de falha dos plugins, e o **Voz** (`voice`: que fluxos passam pelo filtro e as entradas que dizem isso; `voice_filter`: o filtro do aplicativo de microfone, pelo `biglinux-microphone-cli`, até o filtro ser do BigSound). Só o módulo `sound` fala com o PipeWire, pelo `bigsound-audio`: lê os metadados do BigSound e o nó do dispositivo em uso, e publica o espelho de cada mudança sob a trava. Não fala com o D-Bus ou o GTK; inicia programas só pelo `tool` (com prazo e limite de saída) e o processo filho que monta um modelo de cabeça |
| `bigsound-cli` | `crates/cli` | O comando `bigsound` e o `bigsound doctor`: mudam o estado sozinhos, pelo `bigsound-core` e pelo `bigsound-audio`, sem serviço, o `bigsound voice` incluído. `bigsound sync` publica os arquivos de novo a cada início do WirePlumber, pela unidade `bigsound-sync.service`; o subcomando interno `notify-faults` manda a notificação de falha dos plugins, pela `bigsound-faults.path` (as unidades ficam em `data/`); o interno `build-head-model` é o processo filho confinado que monta um modelo de cabeça |
| `bigsound-app` | `crates/gtk-app` | A janela GTK4 e libadwaita, com a tradução: lê e muda o estado pelo `bigsound-core` e pelo `bigsound-audio`, como o comando, o Voz incluído, sem serviço |
| `bigsound-audio` | `crates/audio` | A conexão com o PipeWire: a leitura do grafo para as páginas de mixer, as escritas de volume, mudo e destino, e a leitura e escrita dos metadados com nome, como `bigsound-devices`. Não depende do `bigsound-core`, para que outro programa ligue só o grafo |
| `bigsound-qa` | `crates/qa` | A cadeia inteira dos módulos em Rust, sem PipeWire, para os testes e a medida de desempenho |
| `biglinux-microphone` | `crates/biglinux-microphone` | O filtro de ruído do microfone: os ajustes em `~/.config/biglinux-microphone`, e o que eles pedem ao script do BigSound no WirePlumber (o grafo de cada microfone, o cancelador de eco e o filtro de voz que o **Voz** usa), publicado no espelho. Os programas `biglinux-microphone-cli` (ajustes, publicação, diagnóstico, o nível automático e a voz do modelo opcional VoxLock: `voice-print`, em `services::voice_print`) e `biglinux-microphone-probe` (medidas para o diagnóstico). As unidades e a política do WirePlumber ficam em `data/`; o `clippy.toml` da pasta vale para este crate. Os programas que ele inicia passam pelo `subprocess` do `big-os-kit` (big-gtk-kit), por argv com prazo e limite de saída |

Cada módulo define a faixa e o padrão dos seus controles em constantes
`Control` (`big_bass::TARGET_FREQ`, `big_loud::RELEASE_MS`...). O padrão é o
do perfil BigSound. O módulo, o seu plugin LADSPA, o `bigsound-core` e a
janela leem essas constantes; o grafo em `80-bigsound.conf.in` repete os
padrões, e um teste do `bigsound-core` confere a cópia.

A configuração e os scripts do WirePlumber ficam em `configs/wireplumber/`,
as respostas ao impulso da HRTF em `data/hrir/` e a receita do pacote em
`pkgbuild/`.

O filtro de microfone tem mais partes fora dos crates:

| Pasta | O que é dela |
|---|---|
| `microphone/applet` | O applet da bandeja do Plasma, os ícones de estado e o teste dele |
| `microphone/po` | Os catálogos do domínio `biglinux-microphone`, do applet e do nome da saída do filtro de voz, separados dos do BigSound; `LINGUAS` lista os revisados, que o pacote instala |
| `scripts/microphone` | As ferramentas de tradução com os testes delas, o Miri do filtro e a bancada de medida dos modelos (`calibrate/`, com um crate próprio fora do workspace) |
| `docs/microphone` | A documentação do filtro |

Para atualizar os catálogos do microfone depois de mudar um texto, rode
`scripts/microphone/update-translations.sh`.
