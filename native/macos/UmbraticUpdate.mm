#import <AppKit/AppKit.h>
#import <React/RCTBridgeModule.h>
#import "UMUpdater.h"
#import "UMUpdateSupport.h"
#include "../shared/UpdateRelease.h"
#include <stdexcept>

// macos/Umbratic-macOS/AppDelegate.mm: ends the engine and waits for it, before the app quits for an update.
void UmbraticStopEngine(void);

// The in-app updater, ported from Relua's module: the interface checks GitHub for a newer release, then asks
// this module to download, verify and install it. Method names, arguments and results are Relua's.
@interface UmbraticUpdate : NSObject <RCTBridgeModule>
@end

// The updater keeps its paths in unguarded fields, so its calls stay on one serial queue.
static dispatch_queue_t UmbraticUpdateQueue(void)
{
  static dispatch_queue_t queue;
  static dispatch_once_t once;
  dispatch_once(&once, ^{ queue = dispatch_queue_create("ai.umbratic.update", DISPATCH_QUEUE_SERIAL); });
  return queue;
}

@implementation UmbraticUpdate

RCT_EXPORT_MODULE(UmbraticUpdate)

+ (BOOL)requiresMainQueueSetup { return NO; }

- (dispatch_queue_t)methodQueue { return UmbraticUpdateQueue(); }

RCT_REMAP_METHOD(appBuild, appBuildWithResolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  NSString *version = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"];
  NSString *architecture = UMUpdateArchitecture();
  if (![version isKindOfClass:NSString.class] || !version.length || !architecture.length) {
    reject(@"version", @"The installed version could not be read. Reinstall Umbratic to check for updates.", nil);
    return;
  }
  resolve(@{@"version": version, @"platform": @"macos", @"architecture": architecture});
}

RCT_REMAP_METHOD(openUpdateRelease, openUpdateRelease:(NSString *)tag download:(BOOL)download resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  auto url = umbratic::updates::releaseUrl(tag.UTF8String ?: "", "macos", UMUpdateArchitecture().UTF8String, download);
  if (url.empty()) {
    reject(@"update", @"The update link is invalid. Check for updates again.", nil);
    return;
  }
  NSURL *target = [NSURL URLWithString:[NSString stringWithUTF8String:url.c_str()]];
  dispatch_async(dispatch_get_main_queue(), ^{
    if ([NSWorkspace.sharedWorkspace openURL:target]) resolve(nil);
    else reject(@"browser", @"Could not open your browser. Check your default browser and try again.", nil);
  });
}

RCT_REMAP_METHOD(prepareUpdate, prepareUpdate:(NSString *)tag resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  try {
    [[UMUpdater shared] prepare:tag];
    resolve(nil);
  } catch (const std::exception &error) {
    reject(@"update", [NSString stringWithUTF8String:error.what()], nil);
  }
}

RCT_REMAP_METHOD(updateState, updateStateWithResolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  try {
    resolve([[UMUpdater shared] state]);
  } catch (const std::exception &error) {
    reject(@"update", [NSString stringWithUTF8String:error.what()], nil);
  }
}

RCT_REMAP_METHOD(installUpdate, installUpdateWithResolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  try {
    [[UMUpdater shared] install];
    resolve(nil);
    // `applicationWillTerminate:` flushes unsaved drafts to SQLite and then stops the engine and waits for it
    // before the process exits; the update helper waits for both processes before swapping the bundle.
    dispatch_async(dispatch_get_main_queue(), ^{
      [NSApp terminate:nil];
    });
  } catch (const std::exception &error) {
    reject(@"update", [NSString stringWithUTF8String:error.what()], nil);
  }
}

@end
