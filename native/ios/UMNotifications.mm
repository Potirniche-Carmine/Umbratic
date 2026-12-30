// The phone's notifications: posted by the app itself, from what the computer it is open on tells it, while the app
// is open or for the short while iOS lets it run after it is left. There is no push service: nothing reaches a phone
// whose app is closed. A tap opens the chat or task it is about.
#import <React/RCTBridgeModule.h>
#import <React/RCTEventEmitter.h>
#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>

@class UMNotifications;

// A tap heard before the interface listened (the tap opened the app): told once it listens.
static NSDictionary *UMPendingTap = nil;
static __weak UMNotifications *UMListening = nil;

@interface UMNotifications : RCTEventEmitter <RCTBridgeModule>
- (void)tellTap:(NSDictionary *)target;
@end

// Shows a notification over the app while it is open, and hands a tap to the interface.
@interface UMNotificationCenterDelegate : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation UMNotificationCenterDelegate

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler
{
  completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList | UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler
{
  NSDictionary *info = response.notification.request.content.userInfo;
  NSMutableDictionary *target = [NSMutableDictionary new];
  for (NSString *key in @[@"channelId", @"taskId", @"computer"]) {
    if ([info[key] isKindOfClass:NSString.class]) target[key] = info[key];
  }
  dispatch_async(dispatch_get_main_queue(), ^{
    UMNotifications *module = UMListening;
    if (module) [module tellTap:target];
    else UMPendingTap = target;
  });
  completionHandler();
}

@end

static UMNotificationCenterDelegate *UMCenterDelegate = nil;

// Called as the app launches, before a tap that opened it is handed over.
void UmbraticInstallNotifications(void)
{
  if (UMCenterDelegate) return;
  UMCenterDelegate = [UMNotificationCenterDelegate new];
  UNUserNotificationCenter.currentNotificationCenter.delegate = UMCenterDelegate;
}

static NSString *UMStatusName(UNAuthorizationStatus status)
{
  switch (status) {
    case UNAuthorizationStatusNotDetermined: return @"undetermined";
    case UNAuthorizationStatusDenied: return @"denied";
    default: return @"allowed";
  }
}

@implementation UMNotifications {
  BOOL _observing;
  UIBackgroundTaskIdentifier _awhile;
  RCTPromiseResolveBlock _awhileOver;
}

RCT_EXPORT_MODULE(UmbraticNotifications)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (dispatch_queue_t)methodQueue
{
  return dispatch_get_main_queue();
}

- (instancetype)init
{
  if ((self = [super init])) {
    _awhile = UIBackgroundTaskInvalid;
    UmbraticInstallNotifications();
  }
  return self;
}

- (NSArray<NSString *> *)supportedEvents
{
  return @[@"UmbraticNotificationClick"];
}

- (void)startObserving
{
  _observing = YES;
  UMListening = self;
  if (UMPendingTap) {
    NSDictionary *target = UMPendingTap;
    UMPendingTap = nil;
    dispatch_async(dispatch_get_main_queue(), ^{ [self sendEventWithName:@"UmbraticNotificationClick" body:target]; });
  }
}

- (void)stopObserving
{
  _observing = NO;
  if (UMListening == self) UMListening = nil;
}

- (void)tellTap:(NSDictionary *)target
{
  if (_observing) [self sendEventWithName:@"UmbraticNotificationClick" body:target];
  else UMPendingTap = target;
}

// Whether the person let Umbratic notify: "allowed", "denied", or "undetermined" before they were asked.
RCT_EXPORT_METHOD(status:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  [UNUserNotificationCenter.currentNotificationCenter getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
    resolve(UMStatusName(settings.authorizationStatus));
  }];
}

// Asks the person once; iOS remembers the answer and asks no more. Gives the status after.
RCT_EXPORT_METHOD(ask:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
  [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound | UNAuthorizationOptionBadge)
                        completionHandler:^(BOOL granted, NSError *error) {
    [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
      resolve(UMStatusName(settings.authorizationStatus));
    }];
  }];
}

RCT_EXPORT_METHOD(notify:(NSDictionary *)notice)
{
  UNMutableNotificationContent *content = [UNMutableNotificationContent new];
  content.title = [notice[@"title"] isKindOfClass:NSString.class] ? notice[@"title"] : @"Umbratic";
  content.body = [notice[@"body"] isKindOfClass:NSString.class] ? notice[@"body"] : @"";
  content.sound = [notice[@"sound"] isEqual:@NO] ? nil : UNNotificationSound.defaultSound;
  NSMutableDictionary *target = [NSMutableDictionary new];
  for (NSString *key in @[@"channelId", @"taskId", @"computer"]) {
    if ([notice[key] isKindOfClass:NSString.class]) target[key] = notice[key];
  }
  content.userInfo = target;
  if (target[@"channelId"]) {
    content.threadIdentifier = target[@"computer"]
      ? [NSString stringWithFormat:@"%@/%@", target[@"computer"], target[@"channelId"]]
      : target[@"channelId"];
  }
  UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString content:content trigger:nil];
  [UNUserNotificationCenter.currentNotificationCenter addNotificationRequest:request withCompletionHandler:nil];
}

// Keeps the app running for the short while iOS gives an app that was just left, so what finishes meanwhile is told.
// Resolves when that time is up or `endAwhile` ends it.
RCT_EXPORT_METHOD(keepAwhile:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  [self endAwhile];
  _awhileOver = resolve;
  __weak UMNotifications *weakSelf = self;
  __block UIBackgroundTaskIdentifier task = UIBackgroundTaskInvalid;
  task = [UIApplication.sharedApplication beginBackgroundTaskWithName:@"Umbratic notifications" expirationHandler:^{
    UMNotifications *strongSelf = weakSelf;
    if (strongSelf && strongSelf->_awhile == task) {
      [strongSelf endAwhile];
    } else if (task != UIBackgroundTaskInvalid) {
      [UIApplication.sharedApplication endBackgroundTask:task];
    }
  }];
  _awhile = task;
  if (_awhile == UIBackgroundTaskInvalid) [self endAwhile];
}

RCT_EXPORT_METHOD(endAwhile)
{
  RCTPromiseResolveBlock over = _awhileOver;
  _awhileOver = nil;
  if (over) over(nil);
  if (_awhile != UIBackgroundTaskInvalid) {
    [UIApplication.sharedApplication endBackgroundTask:_awhile];
    _awhile = UIBackgroundTaskInvalid;
  }
}

@end
