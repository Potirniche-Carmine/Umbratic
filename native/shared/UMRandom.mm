// The secure random numbers for the iPhone's and the Mac's remote-control keys and each session's ephemeral key: the
// system's source, handed to the interface as base64url. packages/app/src/remote/random.ts takes them; without this
// module the app refuses to pair. Both Xcode projects (ios/, macos/) compile this one file.
#import <React/RCTBridgeModule.h>
#import <Security/Security.h>

@interface UMRandom : NSObject <RCTBridgeModule>
@end

@implementation UMRandom

RCT_EXPORT_MODULE(UmbraticRandom)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

RCT_EXPORT_BLOCKING_SYNCHRONOUS_METHOD(bytes:(double)count)
{
  NSUInteger length = (NSUInteger)count;
  if (length == 0 || length > 4096) return [NSNull null];
  NSMutableData *data = [NSMutableData dataWithLength:length];
  if (SecRandomCopyBytes(kSecRandomDefault, length, data.mutableBytes) != errSecSuccess) return [NSNull null];
  NSString *text = [data base64EncodedStringWithOptions:0];
  text = [text stringByReplacingOccurrencesOfString:@"+" withString:@"-"];
  text = [text stringByReplacingOccurrencesOfString:@"/" withString:@"_"];
  return [text stringByReplacingOccurrencesOfString:@"=" withString:@""];
}

@end
