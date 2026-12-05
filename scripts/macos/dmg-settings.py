# dmgbuild settings for the Umbratic installer disk image: the app on the left, the Applications
# shortcut on the right, and dmgbuild's own arrow between them (no artwork of our own).
format = 'UDZO'
filesystem = 'HFS+'
files = [defines['app']]
symlinks = {'Applications': '/Applications'}
background = 'builtin-arrow'
window_rect = ((200, 120), (640, 300))
default_view = 'icon-view'
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
include_icon_view_settings = True
arrange_by = None
icon_size = 128
text_size = 13
icon_locations = {'Umbratic.app': (160, 140), 'Applications': (480, 140)}
