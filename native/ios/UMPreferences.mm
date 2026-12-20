// The phone's own settings (Settings › Notifications and Appearance), kept in its user defaults as one JSON text. They
// are no secret, so unlike the pairing they need no Face ID; the interface reads them at once as it starts.
#import <React/RCTBridgeModule.h>

static NSString *const UMPreferencesKey = @"ai.umbratic.phone.preferences";

@interface UMPreferences : NSObject <RCTBridgeModule>
@end

@implementation UMPreferences

RCT_EXPORT_MODULE(UmbraticPreferences)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (NSDictionary *)constantsToExport
{
  return @{@"kept": [NSUserDefaults.standardUserDefaults stringForKey:UMPreferencesKey] ?: @""};
}

RCT_EXPORT_METHOD(keep:(NSString *)value)
{
  [NSUserDefaults.standardUserDefaults setObject:value forKey:UMPreferencesKey];
}

@end
