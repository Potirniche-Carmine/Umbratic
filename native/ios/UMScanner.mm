// A camera view that reads QR codes, for pairing: `onCode` with the text of each code it sees. Asks for the camera the
// first time it is shown. `available` says whether this device has a camera at all (a simulator has none).
#import <AVFoundation/AVFoundation.h>
#import <React/RCTComponent.h>
#import <React/RCTViewManager.h>
#import <UIKit/UIKit.h>

@interface UMScannerView : UIView <AVCaptureMetadataOutputObjectsDelegate>
@property (nonatomic, copy) RCTDirectEventBlock onCode;
@property (nonatomic, copy) RCTDirectEventBlock onDenied;
@end

@implementation UMScannerView {
  AVCaptureSession *_session;
  AVCaptureVideoPreviewLayer *_preview;
  dispatch_queue_t _queue;
}

- (instancetype)initWithFrame:(CGRect)frame
{
  if ((self = [super initWithFrame:frame])) {
    self.backgroundColor = UIColor.blackColor;
    self.clipsToBounds = YES;
    _queue = dispatch_queue_create("ai.umbratic.scanner", DISPATCH_QUEUE_SERIAL);
  }
  return self;
}

- (void)didMoveToWindow
{
  [super didMoveToWindow];
  if (self.window) [self start]; else [self stop];
}

- (void)layoutSubviews
{
  [super layoutSubviews];
  _preview.frame = self.bounds;
}

- (void)start
{
  if (_session) return;
  AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
  if (status == AVAuthorizationStatusNotDetermined) {
    __weak UMScannerView *weakSelf = self;
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted) {
      dispatch_async(dispatch_get_main_queue(), ^{
        UMScannerView *view = weakSelf;
        if (!view || !view.window) return;
        if (granted) [view start]; else if (view.onDenied) view.onDenied(@{});
      });
    }];
    return;
  }
  if (status != AVAuthorizationStatusAuthorized) { if (self.onDenied) self.onDenied(@{}); return; }
  AVCaptureDevice *camera = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
  AVCaptureDeviceInput *input = camera ? [AVCaptureDeviceInput deviceInputWithDevice:camera error:nil] : nil;
  if (!input) return;
  AVCaptureSession *session = [AVCaptureSession new];
  if (![session canAddInput:input]) return;
  [session addInput:input];
  AVCaptureMetadataOutput *output = [AVCaptureMetadataOutput new];
  if (![session canAddOutput:output]) return;
  [session addOutput:output];
  [output setMetadataObjectsDelegate:self queue:dispatch_get_main_queue()];
  output.metadataObjectTypes = @[AVMetadataObjectTypeQRCode];
  _preview = [AVCaptureVideoPreviewLayer layerWithSession:session];
  _preview.videoGravity = AVLayerVideoGravityResizeAspectFill;
  _preview.frame = self.bounds;
  [self.layer addSublayer:_preview];
  _session = session;
  dispatch_async(_queue, ^{ [session startRunning]; });
}

- (void)stop
{
  AVCaptureSession *session = _session;
  _session = nil;
  [_preview removeFromSuperlayer];
  _preview = nil;
  if (session) dispatch_async(_queue, ^{ [session stopRunning]; });
}

- (void)captureOutput:(AVCaptureOutput *)output didOutputMetadataObjects:(NSArray<__kindof AVMetadataObject *> *)objects fromConnection:(AVCaptureConnection *)connection
{
  for (AVMetadataObject *object in objects) {
    if (![object isKindOfClass:AVMetadataMachineReadableCodeObject.class]) continue;
    NSString *text = ((AVMetadataMachineReadableCodeObject *)object).stringValue;
    if (text.length && self.onCode) self.onCode(@{@"data": text});
  }
}

@end

@interface UMScannerManager : RCTViewManager
@end

@implementation UMScannerManager

RCT_EXPORT_MODULE(UmbraticScanner)
RCT_EXPORT_VIEW_PROPERTY(onCode, RCTDirectEventBlock)
RCT_EXPORT_VIEW_PROPERTY(onDenied, RCTDirectEventBlock)

+ (BOOL)requiresMainQueueSetup
{
  return YES;
}

- (UIView *)view
{
  return [UMScannerView new];
}

- (NSDictionary *)constantsToExport
{
  return @{@"available": @([AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo] != nil)};
}

@end
