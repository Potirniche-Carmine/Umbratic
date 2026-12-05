/// <reference lib="dom" />
// The interface in a browser tab. The engine serves this page at http://127.0.0.1:<port>/#<key> and the socket beside
// it at /ws; the key of this launch rides in the address's fragment, which a browser never sends to a server.
import {AppRegistry} from 'react-native-web';
import App from '../../../packages/app/src/App';
import {pressEscape} from '../../../packages/app/src/escape';
import {startBrowserShortcuts} from './shortcuts';

const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
const key = decodeURIComponent(location.hash.slice(1));
const engine = key ? {url: `${scheme}://${location.host}/ws`, key} : undefined;

startBrowserShortcuts();
AppRegistry.registerComponent('Umbratic', () => () => <App engine={engine} />);
AppRegistry.runApplication('Umbratic', {rootTag: document.getElementById('root')});

// Escape reaches the interface's own views only while one of them has the focus. After a click on something that
// then went away the focus is on the page itself, so the page hands Escape over.
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && (document.activeElement === document.body || document.activeElement === null) && pressEscape()) event.preventDefault();
});
