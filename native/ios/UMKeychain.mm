// The phone's pairing and keys, in the Keychain: on this device only, never synced or backed up to another device,
// and only while the device has a passcode. Reading asks for Face ID (or the passcode). A simulator may have neither,
// so a simulator build alone keeps the item without that check.
#import <React/RCTBridgeModule.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <Security/Security.h>
#import <UIKit/UIKit.h>

static NSString *const UMKeychainService = @"ai.umbratic.app.ios.remote";

@interface UMKeychain : NSObject <RCTBridgeModule>
@end

@implementation UMKeychain {
  dispatch_queue_t _queue;
}

RCT_EXPORT_MODULE(UmbraticKeychain)

// Its constants read the device's name, which UIKit gives on the main thread.
+ (BOOL)requiresMainQueueSetup
{
  return YES;
}

- (instancetype)init
{
  if ((self = [super init])) _queue = dispatch_queue_create("ai.umbratic.keychain", DISPATCH_QUEUE_SERIAL);
  return self;
}

- (dispatch_queue_t)methodQueue
{
  return _queue;
}

- (NSDictionary *)constantsToExport
{
#if TARGET_OS_SIMULATOR
  BOOL simulator = YES;
#else
  BOOL simulator = NO;
#endif
  return @{@"simulator": @(simulator), @"deviceName": UIDevice.currentDevice.name ?: @"iPhone"};
}

static NSMutableDictionary *UMKeychainQuery(NSString *key)
{
  return [@{
    (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
    (__bridge id)kSecAttrService: UMKeychainService,
    (__bridge id)kSecAttrAccount: key,
    (__bridge id)kSecAttrSynchronizable: @NO,
  } mutableCopy];
}

RCT_EXPORT_METHOD(get:(NSString *)key reason:(NSString *)reason resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  NSMutableDictionary *query = UMKeychainQuery(key);
  query[(__bridge id)kSecReturnData] = @YES;
  query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
  LAContext *context = [LAContext new];
  context.localizedReason = reason;
  query[(__bridge id)kSecUseAuthenticationContext] = context;
  CFTypeRef found = NULL;
  OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &found);
  if (status == errSecItemNotFound) { resolve([NSNull null]); return; }
  if (status == errSecUserCanceled || status == errSecAuthFailed) { reject(@"cancelled", @"Not unlocked.", nil); return; }
  if (status != errSecSuccess || !found) { reject(@"keychain", [NSString stringWithFormat:@"The Keychain refused (%d).", (int)status], nil); return; }
  NSData *data = (__bridge_transfer NSData *)found;
  resolve([[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] ?: [NSNull null]);
}

RCT_EXPORT_METHOD(set:(NSString *)key value:(NSString *)value resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  NSData *data = [value dataUsingEncoding:NSUTF8StringEncoding];
  if (!data) {
    reject(@"keychain", @"Could not encode the pairing.", nil);
    return;
  }
  NSMutableDictionary *item = UMKeychainQuery(key);
  item[(__bridge id)kSecValueData] = data;
#if TARGET_OS_SIMULATOR
  item[(__bridge id)kSecAttrAccessible] = (__bridge id)kSecAttrAccessibleWhenUnlockedThisDeviceOnly;
#else
  __block BOOL protectedAvailable = YES;
  if (NSThread.isMainThread) {
    protectedAvailable = UIApplication.sharedApplication.protectedDataAvailable;
  } else {
    dispatch_sync(dispatch_get_main_queue(), ^{
      protectedAvailable = UIApplication.sharedApplication.protectedDataAvailable;
    });
  }
  if (!protectedAvailable) {
    // Do not delete the existing pairings while the device is locked and Keychain writes would be refused.
    reject(@"locked", @"Unlock this iPhone to update pairings.", nil);
    return;
  }
  CFErrorRef error = NULL;
  SecAccessControlRef access = SecAccessControlCreateWithFlags(
    kCFAllocatorDefault, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, kSecAccessControlUserPresence, &error);
  if (!access) {
    if (error) CFRelease(error);
    reject(@"keychain", @"This iPhone needs a passcode to keep a pairing.", nil);
    return;
  }
  item[(__bridge id)kSecAttrAccessControl] = (__bridge_transfer id)access;
#endif
  SecItemDelete((__bridge CFDictionaryRef)UMKeychainQuery(key));
  OSStatus status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
  if (status != errSecSuccess) {
    reject(@"keychain", status == errSecNotAvailable || status == errSecAuthFailed
      ? @"This iPhone needs a passcode to keep a pairing."
      : [NSString stringWithFormat:@"The Keychain refused (%d).", (int)status], nil);
    return;
  }
  resolve(@YES);
}

RCT_EXPORT_METHOD(remove:(NSString *)key resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  OSStatus status = SecItemDelete((__bridge CFDictionaryRef)UMKeychainQuery(key));
  if (status != errSecSuccess && status != errSecItemNotFound) {
    reject(@"keychain", [NSString stringWithFormat:@"The Keychain refused (%d).", (int)status], nil);
    return;
  }
  resolve(@YES);
}

@end
