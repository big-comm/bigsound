"""Reading and acting on BigSound's window as a screen reader does, through
AT-SPI, and with real input through the compositor's EIS where a control
offers a screen reader no action. test-gui.py drives the window with them."""
import functools
import importlib.util
import os
from pathlib import Path

import gi

gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, GLib

spec = importlib.util.spec_from_file_location('test_routing', Path(__file__).with_name('test-routing.py'))
routing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(routing)

# An accessible or a graph object the page has not made yet raises one of
# these; the wait goes on.
wait_for = functools.partial(routing.wait_for, seconds=20, transient=(
    OSError, ValueError, KeyError, AssertionError, RuntimeError, StopIteration, AttributeError))


def accessibles(name, role, showing=True):
    """The app's elements named `name` (any name when it is None) with
    `role`, only those on screen unless `showing` is false."""
    desktop = Atspi.get_desktop(0)
    stack = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    while stack:
        node = stack.pop()
        if node is None:
            continue
        try:
            if showing and node.get_role() != Atspi.Role.APPLICATION \
                    and not node.get_state_set().contains(Atspi.StateType.SHOWING):
                continue
            if name in (None, node.get_name()) and node.get_role_name() == role:
                yield node
            stack.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
        except GLib.Error:
            continue


# A list item is read as its name: GTK names no row after its content.
CONTROL_ROLES = {'button', 'toggle button', 'check box', 'radio button', 'switch', 'slider', 'spin button',
                 'combo box', 'text', 'entry', 'link', 'menu item', 'list item'}


def unnamed_controls():
    """The controls and list items on screen that a screen reader would
    announce without a name, each under its nearest named ancestor."""
    found = []
    for role in CONTROL_ROLES:
        for node in accessibles('', role):
            ancestor = node.get_parent()
            while ancestor is not None and not ancestor.get_name():
                ancestor = ancestor.get_parent()
            found.append(f'{role} under {ancestor.get_role_name()} {ancestor.get_name()!r}' if ancestor else role)
    return found


def accessible(name, role, showing=True):
    return next(accessibles(name, role, showing), None)


def actionable(name, role, showing=True):
    """The element named `name` that takes an action, or None. An
    AdwSwitchRow and its switch share a name; the switch is the one with
    the action."""
    return next((node for node in accessibles(name, role, showing)
                 if node.get_action_iface() and node.get_action_iface().get_n_actions()), None)


def press(name, role, showing=True):
    """Act on the element as a screen reader does."""
    node = wait_for(lambda: actionable(name, role, showing), name)
    assert node.get_action_iface().do_action(0), name


def pressed(name, role):
    node = accessible(name, role)
    return node is not None and node.get_state_set().contains(Atspi.StateType.PRESSED)


def eis_input():
    """Real keyboard and pointer input into the hidden session through its
    compositor's EIS: the libei client of the tooling gui-run comes from."""
    path = (Path(os.environ.get('BIGAGENTS_TOOLS', Path.home() / '.agents'))
            / 'skills/linux-ui-a11y/scripts/eis_input.py')
    if not path.is_file():
        raise SystemExit(f'{path} is missing: the wheel check sends real input through it')
    found = importlib.util.spec_from_file_location('eis_input', path)
    module = importlib.util.module_from_spec(found)
    found.loader.exec_module(module)
    return module


def click(node):
    """Click the middle of `node` with the real pointer, for a control
    that offers a screen reader no action. The compositor centers the
    window."""
    frame = next(accessibles(None, 'frame')).get_extents(Atspi.CoordType.WINDOW)
    box = node.get_extents(Atspi.CoordType.WINDOW)
    with eis_input().Keyboard() as keys:
        width, height = keys.screen()
        keys.click((width - frame.width) // 2 + box.x + box.width // 2,
                   (height - frame.height) // 2 + box.y + box.height // 2)


def sensitive(name, role):
    node = accessible(name, role)
    return node is not None and node.get_state_set().contains(Atspi.StateType.SENSITIVE)
