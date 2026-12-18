#import <UIKit/UIKit.h>

@class RCTReactNativeFactory;
@class ReactNativeDelegate;

@interface AppDelegate : UIResponder <UIApplicationDelegate>

@property (nonatomic, strong) RCTReactNativeFactory *reactNativeFactory;
// The factory holds its delegate weakly.
@property (nonatomic, strong) ReactNativeDelegate *reactNativeDelegate;

@end

@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>

@property (nonatomic, strong) UIWindow *window;

@end
