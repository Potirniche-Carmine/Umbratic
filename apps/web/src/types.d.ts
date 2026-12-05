// React Native for Web ships no types. The page uses two of its exports.
declare module 'react-native-web' {
  import type {ComponentType} from 'react';
  export const AppRegistry: {
    registerComponent(name: string, provider: () => ComponentType): void;
    runApplication(name: string, options: {rootTag: Element | null}): void;
  };
}
