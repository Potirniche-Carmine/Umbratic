// React Native's globals (window, timers, fetch) before anything else is loaded.
import 'react-native/Libraries/Core/InitializeCore';
import {AppRegistry} from 'react-native';
import Phone from './packages/app/src/phone/Phone';
AppRegistry.registerComponent('Umbratic', () => Phone);
