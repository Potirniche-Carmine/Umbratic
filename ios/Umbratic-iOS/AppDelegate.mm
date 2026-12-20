#import "AppDelegate.h"

#import <RCTDefaultReactNativeFactoryDelegate.h>
#import <RCTReactNativeFactory.h>
#import <React/RCTBundleURLProvider.h>
#import <React/RCTLinkingManager.h>
#import <ReactAppDependencyProvider/RCTAppDependencyProvider.h>

// The phone's interface: phone.js, React Native's legacy architecture as on the Mac.
@interface ReactNativeDelegate : RCTDefaultReactNativeFactoryDelegate
@end

@implementation ReactNativeDelegate

- (NSURL *)sourceURLForBridge:(RCTBridge *)bridge
{
  return [self bundleURL];
}

- (NSURL *)bundleURL
{
#if DEBUG
  return [[RCTBundleURLProvider sharedSettings] jsBundleURLForBundleRoot:@"phone"];
#else
  return [[NSBundle mainBundle] URLForResource:@"main" withExtension:@"jsbundle"];
#endif
}

@end

// native/ios/UMNotifications.mm: a tap on a notification that opens the app is heard from launch on.
extern void UmbraticInstallNotifications(void);

@implementation AppDelegate

- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions
{
  UmbraticInstallNotifications();
  _reactNativeDelegate = [ReactNativeDelegate new];
  _reactNativeDelegate.dependencyProvider = [RCTAppDependencyProvider new];
  _reactNativeFactory = [[RCTReactNativeFactory alloc] initWithDelegate:_reactNativeDelegate];
  return YES;
}

- (UISceneConfiguration *)application:(UIApplication *)application
    configurationForConnectingSceneSession:(UISceneSession *)session
                                   options:(UISceneConnectionOptions *)options
{
  UISceneConfiguration *configuration = [[UISceneConfiguration alloc] initWithName:@"Default" sessionRole:session.role];
  configuration.delegateClass = [SceneDelegate class];
  return configuration;
}

@end

// iOS gives the app its window through a scene.
@implementation SceneDelegate

- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options
{
  if (![scene isKindOfClass:[UIWindowScene class]]) return;
  AppDelegate *app = (AppDelegate *)UIApplication.sharedApplication.delegate;
  self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
  // A pairing link that opened the app is what Linking.getInitialURL gives.
  NSURL *url = options.URLContexts.anyObject.URL;
  NSDictionary *launchOptions = url ? @{UIApplicationLaunchOptionsURLKey: url} : @{};
  [app.reactNativeFactory startReactNativeWithModuleName:@"Umbratic" inWindow:self.window launchOptions:launchOptions];
}

// umbratic://pair?... reaches the interface through Linking; it asks before it pairs.
- (void)scene:(UIScene *)scene openURLContexts:(NSSet<UIOpenURLContext *> *)contexts
{
  for (UIOpenURLContext *context in contexts) {
    [RCTLinkingManager application:UIApplication.sharedApplication openURL:context.URL options:@{}];
  }
}

@end
