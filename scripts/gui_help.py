"""The journeys of the window's help: the main menu, "What is happening?",
"Support report", "Copy for an AI assistant" and About. test-gui.py runs them in its hidden session, through gui_atspi."""
import json
import os
import pwd
import re
import socket
import time
from pathlib import Path

import gi

gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, GLib
from gui_atspi import accessible, accessibles, click, press, routing, wait_for

SINK = 'alsa_output.fake_internal.analog-stereo'
SYMPTOMS = ['Não ouço som nenhum', 'Meu microfone não funciona', 'Meu microfone está baixo ou distorce',
            'O som picota ou demora a começar', 'Ouço de um lado só', 'Um programa está sem som',
            'O fone Bluetooth soa mal', 'A TV ou o monitor (HDMI) não aparece',
            'O som parou depois de suspender o computador']
KEPT_SYMPTOMS = ['O som sai no lugar errado', 'O volume está baixo mesmo em 100 %']
TROUBLE_TITLE = 'O que está acontecendo?'
TROUBLE_INTRO = 'Escolha o que você percebe. O que o BigSound detecta sozinho já aparece no Início.'
REPORT_INTRO = 'Copie e envie a quem está ajudando você. Endereços, nomes e números de série saem antes de copiar.'
SERVICE_RESTART_FAILED = 'Não foi possível reiniciar o serviço de som'
KEEP_AWAKE = 'Não deixar a caixa desligar sozinha'
HEADROOM = 'Deixar o som mais firme (com um pouco de atraso)'
ASSISTANT_TITLE = 'Copiar para um assistente de IA'
ASSISTANT_TEXT = 'Texto para o assistente de IA'
ASSISTANT_INTRO = ('Cole este texto num site de IA para receber sugestões. Confira antes: é exatamente isto que '
                   'vai ser copiado.')
REPORT_TEXT = 'Texto do relatório para o suporte'
# bigsound_core::assistant::TEXT_LIMIT.
TEXT_LIMIT = 6000


def app_connections(gui, app):
    """The app's own connections to the private PipeWire."""
    dump = json.loads(gui.run(['pw-dump']))
    return sum(1 for item in dump if item['type'] == 'PipeWire:Interface:Client'
               and str(item['info']['props'].get('application.process.id')) == str(app.pid))


def children(app):
    """The command lines of the processes the app started and still has."""
    found = []
    for task in Path(f'/proc/{app.pid}/task').iterdir():
        try:
            listed = (task / 'children').read_text(encoding='utf-8').split()
        except FileNotFoundError:
            # A thread that ended since the folder was listed.
            continue
        for child in listed:
            try:
                found.append(Path(f'/proc/{child}/cmdline').read_bytes().replace(b'\0', b' ').decode().strip())
            except OSError:
                continue
    return sorted(found)


def is_inside(node, ancestor):
    while node is not None:
        if node == ancestor:
            return True
        node = node.get_parent()
    return False


def button_beside(heading, name):
    """The button `name` nearest the label `heading`: in its alert or its
    dialog, where the dialog under it may have a button of the same name."""
    node = wait_for(lambda: accessible(heading, 'label'), heading)
    while node is not None:
        found = next((button for button in accessibles(name, 'button') if is_inside(button, node)), None)
        if found:
            return found
        node = node.get_parent()
    raise AssertionError(f'no {name} beside {heading}')


def answer_alert(heading, response):
    """Press `response` in the alert headed `heading`, and see it go."""
    assert button_beside(heading, response).get_action_iface().do_action(0), response
    wait_for(lambda: accessible(heading, 'label') is None, f'{heading} answered')


def focused():
    """The name of the control with the keyboard focus."""
    return next((node.get_name() for role in ('button', 'toggle button', 'list item', 'text')
                 for node in accessibles(None, role)
                 if node.get_state_set().contains(Atspi.StateType.FOCUSED)), None)


def close_dialog(title, heading=None):
    """Close the dialog titled `title` with its own Close; `heading` is a
    label only it shows, when its title is also another's."""
    heading = heading or title
    assert button_beside(heading, 'Fechar').get_action_iface().do_action(0), 'Close'
    wait_for(lambda: accessible(heading, 'label') is None, f'{title} closed')


def box(node):
    return node.get_extents(Atspi.CoordType.WINDOW)


def bring_into_view(node):
    """Scroll the list `node` is in until it sits near the list's top: GTK
    answers no AT-SPI ScrollTo, but a scroll bar takes a value."""
    pane = node.get_parent()
    while pane is not None and pane.get_role_name() != 'scroll pane':
        pane = pane.get_parent()
    bar = next((bar for bar in accessibles('', 'scroll bar') if is_inside(bar, pane)
                and box(bar).height > box(bar).width and bar.get_value_iface().get_maximum_value() > 0), None)
    if bar is None:
        return
    value = bar.get_value_iface()
    target = value.get_current_value() + box(node).y - box(pane).y - 12
    value.set_current_value(min(max(target, 0), value.get_maximum_value()))
    time.sleep(.4)


def open_row(name):
    """Click the row `name`, scrolled into view first: a row that opens
    something offers a screen reader no action, so the pointer does."""
    node = wait_for(lambda: accessible(name, 'list item'), name)
    bring_into_view(node)
    click(wait_for(lambda: accessible(name, 'list item'), name))


def shown_text(name):
    """What the read-only text view named `name` shows."""
    text = accessible(name, 'text').get_text_iface()
    return Atspi.Text.get_text(text, 0, Atspi.Text.get_character_count(text))


def clipboard(gui):
    """The text on the hidden session's clipboard."""
    return gui.session.run('wl-paste', '--no-newline')


def without_identity(text):
    """Whether `text` names neither this host, nor this user, nor the home."""
    host, user = socket.gethostname(), pwd.getpwuid(os.getuid()).pw_name
    return str(Path.home()) not in text and not any(
        re.search(rf'(?<![\w-]){re.escape(word)}(?![\w-])', text) for word in (host, user))


def open_from_menu(item, shows):
    press('Menu principal', 'toggle button')
    press(item, 'button')
    wait_for(lambda: accessible(shows, 'label'), shows)


def main_menu(gui):
    """The menu offers the profiles, the two ways to get help and About, and
    calls nothing a diagnosis."""
    press('Menu principal', 'toggle button')
    items = ['Salvar como perfil…', 'Importar perfil…', 'Exportar perfil…', 'O que está acontecendo?…',
             'Relatório para o suporte…', 'Sobre o BigSound']
    found = [wait_for(lambda item=item: accessible(item, 'button'), item) for item in items]
    assert [box(node).y for node in found] == sorted(box(node).y for node in found), 'the menu in order'
    assert accessible('Relatório de diagnóstico…', 'button') is None, 'the old name of the report'
    capture = gui.shot('help-menu')
    press('Menu principal', 'toggle button')
    wait_for(lambda: accessible('Sobre o BigSound', 'button') is None, 'the main menu closed')
    return [capture]


def muted_microphone_fix(gui, app):
    """Under "My microphone does not work", the microphone muted from
    outside is said with Unmute, which unmutes it, and the finding follows
    the window's reading without a connection of its own."""
    run = gui.run
    microphone = run(['pactl', 'get-default-source']).strip()

    def muted():
        return run(['pactl', 'get-source-mute', microphone]).strip() == 'Mute: yes'

    def unmute_button():
        return next((node for node in accessibles(None, 'button')
                     if node.get_name().startswith('Ativar o som de ')), None)

    connections = app_connections(gui, app)
    run(['pactl', 'set-source-mute', microphone, '1'])
    open_row('Meu microfone não funciona')
    wait_for(unmute_button, 'the muted microphone said')
    assert accessible('Ver o microfone em Falar', 'list item'), 'the way to Speak'
    assert accessible('Ouvir minha voz', 'list item'), 'the playback of the microphone'
    captures = [gui.shot('help-trouble-muted')]
    assert unmute_button().get_action_iface().do_action(0), 'Unmute'
    wait_for(lambda: not muted() and unmute_button() is None, 'the microphone unmuted')
    wait_for(lambda: any(node.get_name().endswith(' está ouvindo') for node in accessibles(None, 'label')),
             'the finding following the unmute')
    assert app_connections(gui, app) == connections, 'the dialog reads the window\'s own graph'
    return captures


def sound_test_and_restart(gui):
    """One symptom is open at a time; Test plays the tone on the output in
    use; Restart asks systemd, which the private session does not have, so
    the failure is said."""
    def tone():
        found = json.loads(gui.run(['pw-dump']))
        names = {o['id']: o['info']['props'].get('node.name') for o in found if o['type'].endswith('Node')}
        return any(o['type'].endswith('Link') and names.get(o['info']['output-node-id']) == 'bigsound.test-tone'
                   and names.get(o['info']['input-node-id']) == SINK for o in found)

    open_row('Não ouço som nenhum')
    wait_for(lambda: accessible('Testar o som em Alto-falantes', 'button'), 'Test the sound')
    wait_for(lambda: accessible('Ver o microfone em Falar', 'list item') is None, 'the other symptom closed')
    assert accessible('Ver onde o som toca e o volume', 'list item'), 'the way to Listen'
    captures = [gui.shot('help-trouble-answer')]
    press('Testar o som em Alto-falantes', 'button')
    wait_for(tone, 'the tone plays on the speakers')
    open_row('O som parou depois de suspender o computador')
    press('Reiniciar o serviço de som', 'button')
    answer_alert(SERVICE_RESTART_FAILED, 'Fechar')
    return captures


def measurement(gui, app):
    """Measure 5 seconds opens a connection of its own for the watch and
    closes it with the finding. On a sound chip that powers down both
    corrections are offered: Try it asks first, then writes one rule
    file. Returns the captures and the rule file, None when this watch did
    not end on a sleeping sound chip."""
    sink = gui.run(['pactl', 'get-default-sink']).strip()
    rule = gui.session.config / 'wireplumber/wireplumber.conf.d' / f'52-bigsound-awake-{sink}.conf'
    assert app_connections(gui, app) == 1, 'the window alone'
    open_row('O som picota ou demora a começar')
    # Silence into the output: the server runs no cycles to time while nothing plays.
    player = gui.session.start(['pw-cat', '--playback', '--raw', '--target', sink, '/dev/zero'], 'help-player')
    try:
        press('Medir 5 segundos', 'button')
        wait_for(lambda: app_connections(gui, app) == 2, 'the watch connecting')
        wait_for(lambda: accessible('Medir de novo', 'button'), 'a finding', seconds=20)
    finally:
        player.terminate()
        player.wait(timeout=5)
    assert accessible('Nada tocou durante o teste', 'label') is None, 'the watch timed what played'
    assert app_connections(gui, app) == 1, 'the watch closes with its finding'
    captures = [gui.shot('help-trouble-measured')]
    if accessible('Nada foi interrompido enquanto observávamos', 'label') is None:
        print('Rule journey not run: this watch did not end on a sleeping sound chip', flush=True)
        return captures, None
    try_it = [f'Experimentar: {KEEP_AWAKE}', f'Experimentar: {HEADROOM}']
    for name in try_it:
        wait_for(lambda name=name: accessible(name, 'button'), name)
    press(try_it[0], 'button')
    wait_for(lambda: accessible('Reiniciar o serviço de som?', 'label'), 'the question first')
    assert not rule.exists(), 'written before the answer'
    press('Escrever e reiniciar', 'button')
    answer_alert(SERVICE_RESTART_FAILED, 'Fechar')
    assert f'node.name = "{sink}"' in rule.read_text(encoding='utf-8'), 'the rule for the output in use'
    wait_for(lambda: accessible(f'Desfazer: {KEEP_AWAKE}', 'button'), 'the rule in force')
    captures.append(gui.shot('help-trouble-rule'))
    return captures, rule


def watch_stops_on_close(gui, app):
    """Closing the dialog while it measures ends the watch at once."""
    # The watch runs five seconds from the press, which this times once the
    # button takes it: a watch that ends before then was ended by the close.
    wait_for(lambda: any(node.get_action_iface() and node.get_action_iface().get_n_actions()
                         for node in accessibles('Medir de novo', 'button')), 'Measure again ready')
    pressed = time.monotonic()
    press('Medir de novo', 'button')
    wait_for(lambda: app_connections(gui, app) == 2, 'the watch connecting again')
    close_dialog(TROUBLE_TITLE, TROUBLE_INTRO)
    wait_for(lambda: app_connections(gui, app) == 1, 'the watch stopping with the dialog')
    assert time.monotonic() - pressed < 4.5, 'the watch outlived its dialog'


def trouble_leads_out(gui):
    """A way out of a symptom opens the window's page and closes the dialog."""
    for symptom, way, there in [
        ('Meu microfone não funciona', 'Ver o microfone em Falar', 'Remover eco'),
        ('Ouço de um lado só', 'Tocar o mesmo som nos dois lados', 'Todas as saídas em mono'),
    ]:
        open_from_menu('O que está acontecendo?…', TROUBLE_INTRO)
        open_row(symptom)
        open_row(way)
        wait_for(lambda: accessible(TROUBLE_INTRO, 'label') is None, 'the dialog closed')
        wait_for(lambda there=there: accessible(there, 'switch'), f'{there} shown')
    gui.view('home-view')


def assistant_text(gui, app, name, symptom=None):
    """The dialog of the text for an AI assistant, open: the text shown, with
    the symptom it was opened from, within the limit and without the host,
    the user or the home folder; its size said with the locale's grouping;
    Copy copies exactly what is shown and turns into Copied; closing
    leaves no process behind. The text is kept beside the captures."""
    wait_for(lambda: accessible(ASSISTANT_TITLE, 'label'), ASSISTANT_TITLE)
    # The doctor takes a few seconds, up to about eleven.
    def own(name):
        # Beside the dialog's intro: the report under it has a Copy too.
        column = accessible(ASSISTANT_INTRO, 'label').get_parent()
        return next((button for button in accessibles(name, 'button') if is_inside(button, column)), None)

    text = routing.wait_for(lambda: own('Copiar') and shown_text(ASSISTANT_TEXT), 'the text',
                            seconds=40, transient=(AttributeError, GLib.Error))
    assert text.startswith('Analise e sugira soluções passo a passo.'), text[:80]
    for title in ('Sistema', 'Dispositivos', 'Unidades', 'Falhas de plugin do BigSound'):
        assert f'\n{title}' in text, (title, text)
    noticed = f'O que eu percebo: {symptom}.'
    assert (noticed in text) if symptom else ('O que eu percebo' not in text), text[:300]
    assert len(text) <= TEXT_LIMIT, len(text)
    # Never the rejected text in the failure: it holds what it must not.
    assert without_identity(text), 'the text names the host, the user or the home folder'
    size = f'{len(text):,}'.replace(',', '.') + ' caracteres · cabe numa conversa'
    assert accessible(size, 'label'), size
    captures = [gui.shot(name)]
    assert own('Copiar').get_action_iface().do_action(0), 'Copy'
    wait_for(lambda: own('Copiado'), 'Copy done')
    assert clipboard(gui) == text, 'the clipboard holds what is shown'
    (gui.capture / f'{name}-{gui.theme}.txt').write_text(text, encoding='utf-8')
    captures.append(gui.shot(name + '-copied'))
    close_dialog(ASSISTANT_TITLE)
    wait_for(lambda: children(app) == gui.idle_children, 'nothing the dialog started is left')
    return captures


def what_is_happening(gui, app):
    """"What is happening?" from the menu: the nine symptoms in order,
    then the two kept; a symptom's fix; the measurement and its rule; the
    ways out; and the text for an AI with the symptom that is open. Returns
    the captures and the rule file left in force."""
    open_from_menu('O que está acontecendo?…', TROUBLE_INTRO)
    rows = [wait_for(lambda says=says: accessible(says, 'list item'), says) for says in SYMPTOMS + KEPT_SYMPTOMS]
    assert [box(row).y for row in rows] == sorted(box(row).y for row in rows), 'the symptoms in order'
    assert accessible('Nada disso resolveu?', 'label'), 'the footer'
    captures = [gui.shot('help-trouble')]
    captures += muted_microphone_fix(gui, app)
    captures += sound_test_and_restart(gui)
    measured, rule = measurement(gui, app)
    captures += measured
    watch_stops_on_close(gui, app)
    trouble_leads_out(gui)
    open_from_menu('O que está acontecendo?…', TROUBLE_INTRO)
    open_row(SYMPTOMS[-1])
    # Pressing as a screen reader does leaves the focus on the symptom.
    before = wait_for(focused, 'the focus on the symptom')
    press('Pedir ajuda a uma IA', 'button')
    captures += assistant_text(gui, app, 'help-assistant-symptom', SYMPTOMS[-1])
    wait_for(lambda: focused() == before, 'the focus back where it was')
    close_dialog(TROUBLE_TITLE, TROUBLE_INTRO)
    return captures, rule


def report_page(title):
    """Open the report's page `title` from its first page."""
    open_row(title)
    wait_for(lambda: accessible('Voltar', 'button'), title)


def technical_details(gui):
    """Technical details: the doctor said in plain words, its summary
    counting the problems, a row per point, the microphone in use and the
    doctor's own text. Returns the captures and the text."""
    report_page('Detalhes técnicos')

    def summary():
        for label in accessibles(None, 'label'):
            name = label.get_name()
            if name == 'Tudo certo com o som' or name.endswith((' ponto para conferir', ' pontos para conferir')):
                return name
        return None

    # The doctor takes a few seconds, up to about eleven.
    said = routing.wait_for(summary, 'the summary', seconds=30, transient=(AttributeError, GLib.Error))
    text = shown_text(REPORT_TEXT)
    lines = text.splitlines()
    assert lines[0].startswith('version  ') and lines[1].startswith('system   '), text
    assert all(line.startswith(('ok       ', 'problem  ')) for line in lines[2:]), text
    problems = sum(line.startswith('problem  ') for line in lines)
    expected = ('Tudo certo com o som' if problems == 0 else
                f"{problems} {'ponto para conferir' if problems == 1 else 'pontos para conferir'}")
    assert said == expected, (said, text)
    rows = accessible('Pontos para conferir', 'list')
    assert (rows.get_child_count() if rows and problems else 0) == problems, (problems, text)
    assert accessible('Qualidade do filtro de ruído escolhida', 'list item'), 'the microphone group'
    # Before the capture, which would keep what it shows.
    assert without_identity(text), 'the details name the host, the user or the home folder'
    captures = [gui.shot('help-support-details')]
    press('Voltar', 'button')
    wait_for(lambda: accessible(REPORT_INTRO, 'label'), 'the report\'s first page again')
    return captures, text


def paths_page(gui, app):
    """Where the sound goes: the window's own reading in words, a sink with
    what plays into it and the names the server uses; it opens no
    connection of its own."""
    connections = app_connections(gui, app)
    report_page('Por onde o som passa')
    wait_for(lambda: accessible('O que você ouve', 'label') and accessible('Atualizar', 'button'), 'the paths')
    assert accessible('Os nomes que o serviço de som usa', 'label'), 'the identifiers'
    captures = [gui.shot('help-support-paths')]
    press('Atualizar', 'button')
    wait_for(lambda: accessible('O que você ouve', 'label'), 'the paths again')
    assert app_connections(gui, app) == connections, 'the paths read the window\'s own graph'
    press('Voltar', 'button')
    wait_for(lambda: accessible(REPORT_INTRO, 'label'), 'the report\'s first page again')
    return captures


def rules_page(gui, rule):
    """Rules BigSound wrote counts the rule the measurement left and lists
    it with Remove, which asks, then removes its file."""
    wait_for(lambda: accessible('1 regra', 'label'), 'the rule counted')
    report_page('Regras que o BigSound escreveu')

    def remove_button():
        return next((node for node in accessibles(None, 'button')
                     if node.get_name().startswith('Remover a regra de ')), None)

    wait_for(remove_button, 'the rule listed')
    captures = [gui.shot('help-support-rules')]
    assert remove_button().get_action_iface().do_action(0), 'Remove'
    press('Remover e reiniciar', 'button')
    answer_alert(SERVICE_RESTART_FAILED, 'Fechar')
    wait_for(lambda: not rule.exists() and remove_button() is None, 'the rule removed')
    press('Voltar', 'button')
    wait_for(lambda: accessible(REPORT_INTRO, 'label'), 'the report\'s first page again')
    return captures


def support_report(gui, app, rule):
    """Support report from the menu: what it is for, its three pages and
    the way to the text for an AI; Copy copies the technical
    details as they are shown, without the host, the user or the home."""
    open_from_menu('Relatório para o suporte…', REPORT_INTRO)
    for row in ('Por onde o som passa', 'Regras que o BigSound escreveu', 'Detalhes técnicos',
                'Sem ninguém para ajudar agora?'):
        wait_for(lambda row=row: accessible(row, 'list item'), row)
    captures = []
    if rule is not None:
        captures += rules_page(gui, rule)
    wait_for(lambda: accessible('Nenhuma agora', 'label'), 'no rule in force')
    captures.append(gui.shot('help-support'))
    details, text = technical_details(gui)
    captures += details
    captures += paths_page(gui, app)
    press('Copiar o relatório', 'button')
    wait_for(lambda: accessible('Copiado', 'button'), 'Copy done')
    assert clipboard(gui) == text, 'the clipboard holds the technical details'
    open_row('Sem ninguém para ajudar agora?')
    captures += assistant_text(gui, app, 'help-assistant')
    close_dialog('Relatório para o suporte', REPORT_INTRO)
    wait_for(lambda: children(app) == gui.idle_children, 'nothing the report started is left')
    return captures


def about(gui):
    """About credits the projects behind the filters."""
    press('Menu principal', 'toggle button')
    press('Sobre o BigSound', 'button')
    open_row('Créditos')
    for project in ('DeepFilterNet3', 'DPDFNet-2 48 kHz HR', 'GTCRN-AEC (LocalVQE)', 'Silero VAD 6.2.3', 'VoxLock',
                    'speech-enhancement-native', 'SADIE II'):
        wait_for(lambda project=project: any(node.get_name().startswith(project + ': ')
                                             for node in accessibles(None, 'label')), project)
    wait_for(lambda: accessible('Filtros de voz', 'label'), 'the filters\' section')
    for technique in ('Aarts/Larsen: Síntese psicoacústica de graves (BigBass)',
                      'Aphex / BBE: Topologia de excitador (BigClarity)',
                      'Benjamin Bauer (1961): Crossfeed estéreo (BigCross)',
                      'Robert Bristow-Johnson: Fórmulas de biquad RBJ (todos os filtros)'):
        wait_for(lambda technique=technique: accessible(technique, 'label', showing=False), technique)
    capture = gui.shot('help-about')
    press('Voltar', 'button')
    press('Fechar', 'button')
    wait_for(lambda: accessible('Filtros de voz', 'label', showing=False) is None, 'About closed')
    return [capture]


def help_dialogs(gui, app):
    """Every journey of the help, from Home; the app's connections and
    child processes end as they began."""
    gui.view('home-view')
    gui.idle_children = children(app)
    connections = app_connections(gui, app)
    captures = main_menu(gui)
    happening, rule = what_is_happening(gui, app)
    captures += happening
    captures += support_report(gui, app, rule)
    captures += about(gui)
    assert app_connections(gui, app) == connections, 'the help left a connection open'
    return captures
