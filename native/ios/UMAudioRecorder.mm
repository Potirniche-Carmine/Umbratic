// Voice dictation for Remote Control: hears the microphone with AVAudioEngine, as 16 kHz mono 16-bit samples, and gives
// what it heard in pieces while it records (`take`), which go to the paired computer to be written as they are said
// (`dictation.feed`). `stop` closes the microphone and gives the last of it.
#import <AVFoundation/AVFoundation.h>
#import <React/RCTBridgeModule.h>
#import <UIKit/UIKit.h>

@interface UMAudioRecorder : NSObject <RCTBridgeModule>
@end

@implementation UMAudioRecorder {
  AVAudioEngine *_engine;
  /// What the microphone heard since it was last taken, as 16-bit little-endian samples at 16 kHz.
  NSMutableData *_heard;
  BOOL _starting;
}

RCT_EXPORT_MODULE(UmbraticAudio)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (dispatch_queue_t)methodQueue
{
  return dispatch_get_main_queue();
}

/// What was heard since it was last taken, as base64, and nothing is kept of it.
- (NSString *)takeHeard
{
  NSMutableData *heard = _heard;
  if (!heard) {
    return @"";
  }
  NSData *taken;
  @synchronized (heard) {
    taken = [heard copy];
    [heard setLength:0];
  }
  return [taken base64EncodedStringWithOptions:0];
}

/// Closes the microphone and gives up its session.
- (void)close
{
  if (_engine) {
    [_engine.inputNode removeTapOnBus:0];
    [_engine stop];
    _engine = nil;
  }
  [[AVAudioSession sharedInstance] setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
}

RCT_EXPORT_METHOD(start:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  if (_starting || _engine) {
    reject(@"busy", @"Dictation is already recording.", nil);
    return;
  }
  _starting = YES;
  AVAudioSession *session = [AVAudioSession sharedInstance];
  void (^beginWithPermission)(BOOL) = ^(BOOL granted) {
    dispatch_async(dispatch_get_main_queue(), ^{
      self->_starting = NO;
      if (!granted) {
        reject(@"denied", @"Allow Microphone in iPhone Settings for Umbratic.", nil);
        return;
      }
      NSError *error = nil;
      [session setCategory:AVAudioSessionCategoryRecord mode:AVAudioSessionModeMeasurement options:0 error:&error];
      if (!error) {
        [session setActive:YES error:&error];
      }
      if (error) {
        reject(@"session", error.localizedDescription ?: @"Could not start microphone session.", error);
        return;
      }
      AVAudioEngine *engine = [[AVAudioEngine alloc] init];
      AVAudioInputNode *input = engine.inputNode;
      AVAudioFormat *from = [input outputFormatForBus:0];
      AVAudioFormat *to = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:16000 channels:1 interleaved:YES];
      AVAudioConverter *converter = from.sampleRate > 0 && from.channelCount > 0 ? [[AVAudioConverter alloc] initFromFormat:from toFormat:to] : nil;
      if (!converter) {
        [self close];
        reject(@"recorder", @"This iPhone has no microphone to dictate with.", nil);
        return;
      }
      NSMutableData *heard = [NSMutableData data];
      double ratio = 16000.0 / from.sampleRate;
      [input installTapOnBus:0 bufferSize:4096 format:from block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
        AVAudioFrameCount room = (AVAudioFrameCount)ceil(buffer.frameLength * ratio) + 32;
        AVAudioPCMBuffer *out = [[AVAudioPCMBuffer alloc] initWithPCMFormat:to frameCapacity:room];
        __block BOOL given = NO;
        [converter convertToBuffer:out error:nil withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount count, AVAudioConverterInputStatus *status) {
          if (given) {
            *status = AVAudioConverterInputStatus_NoDataNow;
            return nil;
          }
          given = YES;
          *status = AVAudioConverterInputStatus_HaveData;
          return buffer;
        }];
        if (out.frameLength == 0) {
          return;
        }
        @synchronized (heard) {
          [heard appendBytes:out.int16ChannelData[0] length:out.frameLength * sizeof(int16_t)];
        }
      }];
      self->_engine = engine;
      self->_heard = heard;
      [engine prepare];
      if (![engine startAndReturnError:&error]) {
        [self close];
        self->_heard = nil;
        reject(@"record", error.localizedDescription ?: @"Could not start recording.", error);
        return;
      }
      resolve(@YES);
    });
  };
  if (@available(iOS 17.0, *)) {
    [AVAudioApplication requestRecordPermissionWithCompletionHandler:beginWithPermission];
  } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    [session requestRecordPermission:beginWithPermission];
#pragma clang diagnostic pop
  }
}

/// What was heard since it was last taken, as base64 16-bit samples; empty when nothing was.
RCT_EXPORT_METHOD(take:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  resolve([self takeHeard]);
}

/// Closes the microphone and gives the last of what it heard.
RCT_EXPORT_METHOD(stop:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  _starting = NO;
  [self close];
  NSString *rest = [self takeHeard];
  _heard = nil;
  resolve(rest);
}

RCT_EXPORT_METHOD(cancel:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  _starting = NO;
  [self close];
  _heard = nil;
  resolve(nil);
}

@end
