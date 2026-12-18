// Voice dictation for Remote Control: records 16 kHz mono 16-bit PCM WAV via AVAudioRecorder and returns base64 WAV
// bytes to transcribe on the paired computer (`dictation.transcribe`).
#import <AVFoundation/AVFoundation.h>
#import <React/RCTBridgeModule.h>
#import <UIKit/UIKit.h>

@interface UMAudioRecorder : NSObject <RCTBridgeModule>
@end

@implementation UMAudioRecorder {
  AVAudioRecorder *_recorder;
  NSURL *_fileURL;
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

- (void)cleanupRecorder
{
  if (_recorder) {
    if (_recorder.isRecording) {
      [_recorder stop];
    }
    _recorder = nil;
  }
  if (_fileURL) {
    [[NSFileManager defaultManager] removeItemAtURL:_fileURL error:nil];
    _fileURL = nil;
  }
}

RCT_EXPORT_METHOD(start:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  if (_starting || (_recorder && _recorder.isRecording)) {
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
      NSError *sessionError = nil;
      [session setCategory:AVAudioSessionCategoryRecord mode:AVAudioSessionModeMeasurement options:0 error:&sessionError];
      if (!sessionError) {
        [session setActive:YES error:&sessionError];
      }
      if (sessionError) {
        reject(@"session", sessionError.localizedDescription ?: @"Could not start microphone session.", sessionError);
        return;
      }
      [self cleanupRecorder];
      NSString *name = [NSString stringWithFormat:@"umbratic-dictation-%@.wav", NSUUID.UUID.UUIDString];
      NSURL *url = [NSURL fileURLWithPath:[NSTemporaryDirectory() stringByAppendingPathComponent:name]];
      NSDictionary *settings = @{
        AVFormatIDKey: @(kAudioFormatLinearPCM),
        AVSampleRateKey: @(16000.0),
        AVNumberOfChannelsKey: @(1),
        AVLinearPCMBitDepthKey: @(16),
        AVLinearPCMIsFloatKey: @NO,
        AVLinearPCMIsBigEndianKey: @NO,
      };
      NSError *recError = nil;
      AVAudioRecorder *recorder = [[AVAudioRecorder alloc] initWithURL:url settings:settings error:&recError];
      if (!recorder || recError) {
        [session setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
        reject(@"recorder", recError.localizedDescription ?: @"Could not prepare audio recorder.", recError);
        return;
      }
      if (![recorder record]) {
        [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
        [session setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
        reject(@"record", @"Could not start recording.", nil);
        return;
      }
      self->_recorder = recorder;
      self->_fileURL = url;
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

RCT_EXPORT_METHOD(stop:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  _starting = NO;
  if (!_recorder || !_fileURL) {
    resolve(@"");
    return;
  }
  if (_recorder.isRecording) {
    [_recorder stop];
  }
  NSURL *url = _fileURL;
  _recorder = nil;
  _fileURL = nil;
  [[AVAudioSession sharedInstance] setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
  NSData *wav = [NSData dataWithContentsOfURL:url];
  [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
  if (!wav || wav.length <= 44) {
    resolve(@"");
    return;
  }
  resolve([wav base64EncodedStringWithOptions:0]);
}

RCT_EXPORT_METHOD(cancel:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  _starting = NO;
  [self cleanupRecorder];
  [[AVAudioSession sharedInstance] setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
  resolve(nil);
}

@end
