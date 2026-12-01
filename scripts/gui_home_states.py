"""The journeys of Home's service states: WirePlumber running without
BigSound's configuration, WirePlumber restarting in a loop, PipeWire stopped
while the window is open and before it opens. "Restart the sound service"
reaches a stand-in for the person's systemd on the hidden session bus, which
restarts the private session's processes. test-gui.py runs them in its hidden
session; `python3 scripts/gui_home_states.py` runs them alone, with test-gui.py's
options."""
import importlib.util
import re
import socket
import sys
import threading
import time
from pathlib import Path

from gui_atspi import accessible, accessibles, press, routing, sensitive, wait_for
from gui_help import SERVICE_RESTART_FAILED as RESTART_FAILED
from gui_help import (
    answer_alert,
    app_connections,
    assistant_text,
    button_beside,
    children,
)

NOT_LOADED = 'As melhorias não foram carregadas'
LOOPING = 'O serviço de som está reiniciando sem parar'
STILL_LOOPING = 'Reiniciar não resolveu'
STOPPED = 'O serviço de som parou'
# What Listen said of a stopped PipeWire before it told stopped apart.
NOT_LOADED_BANNER = 'O serviço de som não carregou a configuração do BigSound, então nenhum aparelho é processado.'
RESTART_WIREPLUMBER = 'systemctl --user restart wireplumber.service'
RESTART = 'Reiniciar o serviço de som'
RESTARTING = 'Reiniciando o serviço de som…'
NO_SERVICE = 'Sem serviço de som'
UNSTABLE = 'Instável'
PAGES = ['Ouvir', 'Falar', 'Programas', 'Dispositivos']
UNITS = ['pipewire.service', 'pipewire-pulse.service', 'wireplumber.service']
# The pause between the window's tries to reach PipeWire doubles up to a
# minute (bigsound-audio's RETRY_AT_MOST).
REDIAL_AT_MOST = 70

# org.freedesktop.systemd1 as the window calls it: Subscribe, then RestartUnit
# for each unit, each job ending in JobRemoved. Each restart is asked of the
# test over a socket, since the test started the processes it restarts.
STAND_IN = '''
import socket, sys
import dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib

MANAGER = 'org.freedesktop.systemd1.Manager'
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
link = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
link.connect(sys.argv[1])
replies = link.makefile('r', encoding='utf-8')


class Restarts(dbus.service.Object):
    def __init__(self):
        super().__init__(bus, '/org/freedesktop/systemd1')
        self.jobs, self.next = {}, 1

    @dbus.service.method(MANAGER)
    def Subscribe(self):
        pass

    @dbus.service.method(MANAGER, in_signature='ss', out_signature='o')
    def RestartUnit(self, unit, mode):
        job, self.next = self.next, self.next + 1
        path = dbus.ObjectPath(f'/org/freedesktop/systemd1/job/{job}')
        self.jobs[job] = (path, str(unit))
        link.sendall(f'{job} {unit}\\n'.encode())
        return path

    @dbus.service.signal(MANAGER, signature='uoss')
    def JobRemoved(self, job, path, unit, result):
        pass


manager = Restarts()


def answered(*_):
    line = replies.readline()
    if not line:
        loop.quit()
        return False
    job, result = line.split()
    path, unit = manager.jobs.pop(int(job))
    manager.JobRemoved(dbus.UInt32(int(job)), path, unit, result)
    return True


GLib.io_add_watch(link.fileno(), GLib.IO_IN | GLib.IO_HUP, answered)
name = dbus.service.BusName('org.freedesktop.systemd1', bus)
loop = GLib.MainLoop()
loop.run()
'''


def stop(session, args):
    """Stop the processes of the session started as `args`."""
    for proc in session.children:
        if proc.args == args and proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)


def cards(work):
    """The fake cards' command lines, as test-gui.py's start_app runs them."""
    return [[str(work / 'fake-card'), kind] for kind in ('internal', 'hdmi', 'bluetooth')]


def stop_pipewire(session, work):
    """PipeWire stopped, with what lives on it: WirePlumber, pipewire-pulse
    and the fake cards, as systemd's BindsTo and a lost connection do."""
    for args in [['wireplumber'], ['pipewire-pulse'], *cards(work), ['pipewire']]:
        stop(session, args)


def start_pipewire(session, work):
    """PipeWire with its fake cards, and WirePlumber, which it wants."""
    session.start(['pipewire'], 'pipewire')
    routing.wait_for(lambda: session.call('pw-cli', 'info', '0').returncode == 0, 'PipeWire answering')
    for args in cards(work):
        session.start(args, 'card-' + args[1])
    session.start(['wireplumber'], 'wireplumber')


def start_pulse(session):
    session.start(['pipewire-pulse'], 'pipewire-pulse')
    routing.wait_for(lambda: session.call('pactl', 'info').returncode == 0, 'pipewire-pulse')


class Systemd:
    """The stand-in on the session bus, and the test's side of its socket,
    which restarts the units asked for. With `fail`, PipeWire's restart
    ends "failed" and the others "dependency", as systemd ends the jobs of
    units bound to it, and nothing is touched. A restart waits while
    `going` is clear."""

    def __init__(self, gui, work):
        self.session, self.work, self.fail, self.asked, self.error = gui.session, work, False, [], None
        self.going = threading.Event()
        self.going.set()
        # Set by `close`: a restart still held then does nothing.
        self.closing = threading.Event()
        path = work / 'systemd.sock'
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(path))
        self.listener.listen(1)
        script = work / 'systemd-stand-in.py'
        script.write_text(STAND_IN, encoding='utf-8')
        self.process = self.session.start([sys.executable, '-I', str(script), str(path)], 'systemd')
        self.listener.settimeout(15)
        self.link, _ = self.listener.accept()
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()
        routing.wait_for(lambda: '(true,)' in self.session.run(
            'gdbus', 'call', '--session', '--dest', 'org.freedesktop.DBus', '--object-path', '/org/freedesktop/DBus',
            '--method', 'org.freedesktop.DBus.NameHasOwner', 'org.freedesktop.systemd1'), 'the stand-in on the bus')

    def serve(self):
        for line in self.link.makefile('r', encoding='utf-8'):
            job, unit = line.split()
            self.asked.append(unit)
            try:
                result = self.restart(unit)
            except (AssertionError, OSError) as error:
                self.error, result = error, 'failed'
            self.link.sendall(f'{job} {result}\n'.encode())

    def restart(self, unit):
        session, work = self.session, self.work
        self.going.wait(timeout=30)
        if self.closing.is_set():
            return 'canceled'
        if self.fail:
            return 'failed' if unit == 'pipewire.service' else 'dependency'
        if unit == 'pipewire.service':
            stop_pipewire(session, work)
            start_pipewire(session, work)
        elif unit == 'pipewire-pulse.service':
            stop(session, ['pipewire-pulse'])
            start_pulse(session)
        elif unit == 'wireplumber.service':
            stop(session, ['wireplumber'])
            session.start(['wireplumber'], 'wireplumber')
        else:
            return 'failed'
        return 'done'

    def close(self):
        # A restart held by `going` wakes and ends before the session does.
        self.closing.set()
        self.going.set()
        self.process.terminate()
        self.process.wait(timeout=5)
        self.link.close()
        self.listener.close()
        self.thread.join(timeout=5)
        if self.error:
            raise AssertionError(f'a restart in the stand-in failed: {self.error}')


def described(name, role, description):
    node = accessible(name, role)
    return node is not None and node.get_description() == description


def wait_described(name, role, description):
    """Wait for `name` to carry `description`; the timeout says what it carries."""
    try:
        wait_for(lambda: described(name, role, description), f'{name}: {description}')
    except AssertionError:
        node = accessible(name, role)
        raise AssertionError(f'{name} says {node and node.get_description()!r}, not {description!r}') from None


def meters_say(word):
    """Whether both of Home's meters rest on `word`."""
    return sum(node.get_description() == word for node in accessibles(None, 'level bar')) == 2


def back_to_good(seconds=40):
    """Home all good: said in the sidebar, with no sentence on the page."""
    wait_for(lambda: described('Início', 'list item', 'Tudo certo'), 'All good', seconds=seconds)
    for sentence in (NOT_LOADED, LOOPING, STILL_LOOPING, STOPPED):
        wait_for(lambda sentence=sentence: accessible(sentence, 'label') is None, f'{sentence} gone')


def not_loaded(gui, systemd):
    """WirePlumber started with BigSound's drop-in emptied, which also hides
    an installed copy of the same name: "The enhancements were not
    loaded"; Restart the sound service, the drop-in back, restarts the
    three units in order and the state follows."""
    session = gui.session
    dropin = session.config / 'wireplumber/wireplumber.conf.d/80-bigsound.conf'
    text = dropin.read_text(encoding='utf-8')
    stop(session, ['wireplumber'])
    dropin.write_text('# hides the installed 80-bigsound.conf\n', encoding='utf-8')
    try:
        session.start(['wireplumber'], 'wireplumber')
        wait_for(lambda: accessible(NOT_LOADED, 'label'), NOT_LOADED, seconds=30)
        wait_described('Início', 'list item', 'Melhorias não carregadas')
    finally:
        dropin.write_text(text, encoding='utf-8')
    captures = [gui.shot('home-not-loaded')]
    systemd.asked.clear()
    press(RESTART, 'button')
    back_to_good(60)
    assert systemd.asked == UNITS, systemd.asked
    return captures


def restart_loop(gui, app, systemd):
    """WirePlumber killed three times in a row: the loop said with its
    count, the cards and the sidebar "Unstable", the test waiting; a
    restart that does not hold turns it into "Restarting did not help",
    whose Ask an AI for help opens the text that says it; a minute up
    ends it."""
    session = gui.session
    for _ in range(3):
        session.kill_wireplumber()
    wait_for(lambda: accessible(LOOPING, 'label'), LOOPING)
    meaning = next(node.get_name() for node in accessibles(None, 'label') if 'no último minuto' in node.get_name())
    assert re.search(r'caiu [3-9] vezes no último minuto', meaning), meaning
    wait_described('Início', 'list item', 'Serviço de som instável')
    wait_for(lambda: accessible('Falar', 'list item').get_description().endswith(' · ' + UNSTABLE), 'Speak unstable')
    wait_for(lambda: meters_say(UNSTABLE), 'both meters say Unstable')
    assert not sensitive('Testar o som em Alto-falantes', 'button'), 'the test waits'
    assert accessible('Pedir ajuda a uma IA', 'button') is None
    captures = [gui.shot('home-unstable')]
    systemd.going.clear()
    press(RESTART, 'button')
    wait_for(lambda: accessible(RESTARTING, 'button'), 'the button saying the restart')
    assert not sensitive(RESTARTING, 'button'), 'the button waits for the restart'
    systemd.going.set()
    wait_for(lambda: accessible(LOOPING, 'label') and accessible(RESTART, 'button'), 'the restart done', seconds=40)
    session.kill_wireplumber()
    wait_for(lambda: accessible(STILL_LOOPING, 'label'), STILL_LOOPING)
    assert accessible('Reiniciar de novo', 'button') and accessible('Pedir ajuda a uma IA', 'button')
    captures.append(gui.shot('home-still-unstable'))
    press('Pedir ajuda a uma IA', 'button')
    captures += assistant_text(gui, app, 'home-assistant')
    text = (gui.capture / f'home-assistant-{gui.theme}.txt').read_text(encoding='utf-8')
    assert re.search(r'O BigSound viu o WirePlumber cair \d+ vez(es)? no último minuto\.', text), text[:400]
    # A minute after WirePlumber last came back.
    back_to_good(80)
    wait_for(lambda: not accessible('Falar', 'list item').get_description().endswith(UNSTABLE), 'Speak stable')
    return captures


def pipewire_stopped(gui, systemd, work):
    """PipeWire stopped with the window open: "The sound service stopped",
    on Listen too, the meters "No sound service", the other pages "—"; a
    failed restart is said with systemd's word; Restart brings the window
    back, and so does PipeWire coming back by itself."""
    session = gui.session
    stop_pipewire(session, work)
    wait_for(lambda: accessible(STOPPED, 'label'), STOPPED)
    wait_described('Início', 'list item', 'Serviço de som parado')
    for page in PAGES:
        wait_described(page, 'list item', NO_SERVICE)
    assert accessible('—', 'label'), 'the dash under the pages'
    wait_for(lambda: meters_say(NO_SERVICE), 'both meters say No sound service')
    captures = [gui.shot('home-service-stopped')]
    gui.view('listen-view')
    wait_for(lambda: accessible(STOPPED, 'label'), 'Listen saying the service stopped')
    assert accessible(NOT_LOADED_BANNER, 'label') is None, 'Listen blaming WirePlumber'
    assert accessible(RESTART_WIREPLUMBER, 'label') is None, 'Listen restarting WirePlumber alone'
    # No output to change the volume of: none kept from the last one.
    volume = wait_for(lambda: accessible('Volume', 'slider'), "Listen's volume named without an output")
    assert volume.get_value_iface().get_current_value() == 0, volume.get_value_iface().get_current_value()
    # A number typed with no output would move the resting slider.
    assert not sensitive('Volume, em porcentagem', 'text'), 'the volume number rests with the slider'
    captures.append(gui.shot('listen-service-stopped'))
    gui.view('home-view')
    systemd.fail = True
    press(RESTART, 'button')
    button_beside(RESTART_FAILED, 'Fechar')
    said = 'pipewire.service: failed, pipewire-pulse.service: dependency, wireplumber.service: dependency'
    assert accessible(said, 'label'), 'systemd\'s word'
    answer_alert(RESTART_FAILED, 'Fechar')
    systemd.fail = False
    wait_for(lambda: sensitive(RESTART, 'button'), 'the button back after the failure')
    press(RESTART, 'button')
    back_to_good()
    stop_pipewire(session, work)
    wait_for(lambda: accessible(STOPPED, 'label'), STOPPED)
    # Long enough for the window's pause between tries to have grown.
    time.sleep(8)
    start_pipewire(session, work)
    start_pulse(session)
    back_to_good(REDIAL_AT_MOST)
    return captures


def listen_restart(gui, systemd, work):
    """Listen's Restart the sound service, PipeWire stopped: the banner's
    button waits, saying so, as Home's does for the same restart, and the
    three units restart once; the volume number comes back with the
    output."""
    session = gui.session
    stop_pipewire(session, work)
    gui.view('listen-view')
    wait_for(lambda: accessible(STOPPED, 'label'), 'Listen saying the service stopped')
    systemd.asked.clear()
    systemd.going.clear()
    try:
        press(RESTART, 'button')
        wait_for(lambda: accessible(RESTARTING, 'button'), "the banner's button saying the restart")
        assert not sensitive(RESTARTING, 'button'), "the banner's button waits for the restart"
        captures = [gui.shot('listen-restarting')]
        gui.view('home-view')
        wait_for(lambda: accessible(RESTARTING, 'button'), "Home's button saying the same restart")
        assert not sensitive(RESTARTING, 'button'), "Home's button waits for the same restart"
    finally:
        systemd.going.set()
    # WirePlumber left three times within the minute since pipewire_stopped:
    # Home calls it unstable until it has run for a minute.
    back_to_good(80)
    assert systemd.asked == UNITS, systemd.asked
    gui.view('listen-view')
    wait_for(lambda: sensitive('Volume de Alto-falantes, em porcentagem', 'text'), 'the volume number back')
    return captures


def stopped_at_start(gui, app, work, launch):
    """The window opened with PipeWire stopped says so on Home, never
    that the settings could not be read, and comes back with Restart.
    Returns the window `launch` started."""
    session = gui.session
    app.terminate()
    app.wait(timeout=10)
    stop_pipewire(session, work)
    app = launch()
    wait_for(lambda: accessible(STOPPED, 'label'), STOPPED, seconds=30)
    assert accessible('Não foi possível ler as configurações do BigSound', 'label') is None
    press(RESTART, 'button')
    back_to_good()
    return app


def service_states(gui, app, work, launch):
    """Every service state from Home; the window's child processes and
    PipeWire connections end as they began. Returns the captures and the
    window, opened again by `launch` with PipeWire stopped."""
    systemd = Systemd(gui, work)
    try:
        gui.view('home-view')
        back_to_good()
        captures = [gui.shot('home-all-good')]
        gui.idle_children = children(app)
        connections = app_connections(gui, app)
        captures += not_loaded(gui, systemd)
        # The loop kills WirePlumber as a crash would, which a canceler loaded
        # within its grace period answers for (processing.lua's canary).
        gui.run([str(gui.session.target / 'biglinux-microphone-cli'), 'set', 'echo', 'off'])
        wait_for(lambda: (gui.session.metadata().get('canceller') or {}).get('reason') == 'off',
                 'the canceler unloaded')
        captures += restart_loop(gui, app, systemd)
        captures += pipewire_stopped(gui, systemd, work)
        captures += listen_restart(gui, systemd, work)
        wait_for(lambda: children(app) == gui.idle_children, 'the child processes as before')
        wait_for(lambda: app_connections(gui, app) == connections, 'the PipeWire connections as before')
        app = stopped_at_start(gui, app, work, launch)
    finally:
        systemd.close()
    return captures, app


def main():
    """test-gui.py's session and window, then these journeys alone."""
    spec = importlib.util.spec_from_file_location('test_gui', Path(__file__).with_name('test-gui.py'))
    test_gui = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(test_gui)
    test_gui.main(test_gui.parse_args(), service_states)


if __name__ == '__main__':
    main()
